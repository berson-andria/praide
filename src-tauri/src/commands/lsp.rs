//! Generic LSP stdio bridge.
//!
//! The frontend decides which server to run (command + args). Rust only:
//!   * spawns the process,
//!   * parses `Content-Length` framing on stdout and forwards each JSON body,
//!   * frames and writes messages the frontend sends to stdin,
//!   * reports stderr lines and process exit,
//!   * kills the process on request (or when the app drops it).

use crate::services::lsp::{detect, install, registry};
use serde::Serialize;
use std::{
    collections::HashMap,
    path::PathBuf,
    process::Stdio,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};
use tauri::{ipc::Channel, AppHandle, Manager, State};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{ChildStderr, ChildStdin, ChildStdout, Command},
    sync::{oneshot, Mutex},
};
use uuid::Uuid;

/// Events streamed to the frontend over a Tauri `Channel`.
/// Serialized as `{ "event": "message" | "stderr" | "exit", "data": ... }`.
#[derive(Clone, Serialize)]
#[serde(tag = "event", content = "data", rename_all = "camelCase")]
pub enum LspEvent {
    /// One complete JSON-RPC message body (already de-framed).
    Message(String),
    /// One line from the server's stderr (logs).
    Stderr(String),
    /// The process ended; carries the exit code if there was one.
    Exit(Option<i32>),
}

struct LspHandle {
    stdin: Arc<Mutex<ChildStdin>>,
    kill: Option<oneshot::Sender<()>>,
}

#[derive(Default)]
pub struct LspState(Arc<Mutex<HashMap<String, LspHandle>>>);

// ─────────────────────────────────────────────────────────────────────────────
// Paste this block into src-tauri/src/commands/lsp.rs, below the existing commands.
// It replaces `LspServerInfo` and `lsp_servers` from the previous slice (delete those two).
// The imports to change at the top of lsp.rs are listed in the chat message.
// ─────────────────────────────────────────────────────────────────────────────

/// Praide's own language-server folder: installs live here, inside the app-data folder.
fn lsp_root(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(app
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?
        .join("lsp"))
}

/// A registered language server, as the frontend sees it. Camel-case on the wire.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LspServerInfo {
    id: String,
    name: String,
    languages: Vec<String>,
    priority: u32,
    command: String,
    args: Vec<String>,
    install_hint: String,
    homepage: Option<String>,
    /// None: Praide cannot install it here; `install_hint` is for the user.
    install: Option<registry::InstallSummary>,
}

impl From<&registry::ServerDef> for LspServerInfo {
    fn from(def: &registry::ServerDef) -> Self {
        Self {
            id: def.id.clone(),
            name: def.name.clone(),
            languages: def.languages.clone(),
            priority: def.priority,
            command: def.command.clone(),
            args: def.args.clone(),
            install_hint: def.install_hint.clone(),
            homepage: def.homepage.clone(),
            install: def.install.as_ref().and_then(|install| install.summary()),
        }
    }
}

/// The curated language servers, best first. Static: nothing is looked up on this machine, so it is instant.
#[tauri::command]
pub async fn lsp_registry() -> Result<Vec<LspServerInfo>, String> {
    Ok(registry::registry()?
        .servers()
        .iter()
        .map(LspServerInfo::from)
        .collect())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LspAvailability {
    id: String,
    availability: detect::Availability,
}

/// Whether each of `ids` can run here: on the user's PATH (only when `use_path`) or installed by Praide.
/// Detection touches the disk and may run a program briefly, so it runs on blocking threads, in parallel.
#[tauri::command]
pub async fn lsp_availability(
    ids: Vec<String>,
    use_path: bool,
    app: AppHandle,
) -> Result<Vec<LspAvailability>, String> {
    let registry = registry::registry()?;
    let root = lsp_root(&app)?;
    let mut jobs = Vec::with_capacity(ids.len());
    for id in &ids {
        let def = registry
            .get(id)
            .ok_or_else(|| format!("unknown language server: {id}"))?
            .clone();
        let root = root.clone();
        jobs.push(tauri::async_runtime::spawn_blocking(move || {
            LspAvailability {
                availability: detect::check(&def, &root, use_path),
                id: def.id,
            }
        }));
    }
    let mut out = Vec::with_capacity(jobs.len());
    for job in jobs {
        out.push(job.await.map_err(|e| e.to_string())?);
    }
    Ok(out)
}

/// Installs running right now, by server id, each with its cancel flag.
#[derive(Default)]
pub struct LspInstallState(Mutex<HashMap<String, Arc<AtomicBool>>>);

/// Installs one language server into Praide's folder. Progress streams on the channel; the call returns
/// when the install is done. The frontend does not block on it: it awaits the promise and shows the
/// progress. A cancelled install returns the error `"cancelled"`. One install per server at a time.
#[tauri::command]
pub async fn lsp_install(
    server_id: String,
    on_progress: Channel<install::Progress>,
    app: AppHandle,
    state: State<'_, LspInstallState>,
) -> Result<(), String> {
    let def = registry::registry()?
        .get(&server_id)
        .ok_or_else(|| format!("unknown language server: {server_id}"))?
        .clone();
    let root = lsp_root(&app)?;
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let mut running = state.0.lock().await;
        if running.contains_key(&server_id) {
            return Err(format!("{} is already being installed", def.name));
        }
        running.insert(server_id.clone(), cancel.clone());
    }

    let result = tauri::async_runtime::spawn_blocking(move || {
        install::install(&def, &root, &cancel, &|progress| {
            let _ = on_progress.send(progress);
        })
    })
    .await;

    state.0.lock().await.remove(&server_id);
    match result.map_err(|e| e.to_string())? {
        Ok(_) => Ok(()),
        Err(error) => Err(error.into_message()),
    }
}

/// Asks a running install to stop. It stops at the next step and cleans up after itself.
#[tauri::command]
pub async fn lsp_install_cancel(
    server_id: String,
    state: State<'_, LspInstallState>,
) -> Result<(), String> {
    if let Some(flag) = state.0.lock().await.get(&server_id) {
        flag.store(true, Ordering::SeqCst);
    }
    Ok(())
}

/// Removes what Praide installed for one server. Stop its language server first: on Windows a running
/// program cannot be deleted, and the error says so.
#[tauri::command]
pub async fn lsp_uninstall(
    server_id: String,
    app: AppHandle,
    state: State<'_, LspInstallState>,
) -> Result<(), String> {
    registry::registry()?
        .get(&server_id)
        .ok_or_else(|| format!("unknown language server: {server_id}"))?;
    if state.0.lock().await.contains_key(&server_id) {
        return Err("it is being installed; cancel the install first".to_string());
    }
    let root = lsp_root(&app)?;
    tauri::async_runtime::spawn_blocking(move || install::uninstall(&root, &server_id))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn lsp_start(
    state: State<'_, LspState>,
    command: String,
    args: Vec<String>,
    cwd: Option<String>,
    on_event: Channel<LspEvent>,
) -> Result<String, String> {
    let mut cmd = Command::new(&command);
    cmd.args(&args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    // Don't flash a console window on Windows (CREATE_NO_WINDOW).
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("failed to start '{command}': {e}"))?;

    let stdin = child.stdin.take().ok_or("child has no stdin")?;
    let stdout = child.stdout.take().ok_or("child has no stdout")?;
    let stderr = child.stderr.take().ok_or("child has no stderr")?;

    let id = Uuid::new_v4().to_string();
    let (kill_tx, kill_rx) = oneshot::channel::<()>();
    let servers = state.0.clone();

    servers.lock().await.insert(
        id.clone(),
        LspHandle {
            stdin: Arc::new(Mutex::new(stdin)),
            kill: Some(kill_tx),
        },
    );

    tauri::async_runtime::spawn(read_loop(stdout, on_event.clone()));
    tauri::async_runtime::spawn(stderr_loop(stderr, on_event.clone()));

    // This task owns the Child: it waits for exit or a kill request.
    let exit_channel = on_event;
    let exit_id = id.clone();
    tauri::async_runtime::spawn(async move {
        let code = tokio::select! {
            status = child.wait() => status.ok().and_then(|s| s.code()),
            _ = kill_rx => {
                let _ = child.kill().await;
                None
            }
        };
        let _ = exit_channel.send(LspEvent::Exit(code));
        servers.lock().await.remove(&exit_id);
    });

    Ok(id)
}

#[tauri::command]
pub async fn lsp_send(
    state: State<'_, LspState>,
    id: String,
    message: String,
) -> Result<(), String> {
    // Clone the Arc out so the map lock isn't held during the write.
    let stdin = state
        .0
        .lock()
        .await
        .get(&id)
        .map(|h| h.stdin.clone())
        .ok_or("unknown language server")?;

    let mut writer = stdin.lock().await;
    // Content-Length is the body size in BYTES, not characters.
    let header = format!("Content-Length: {}\r\n\r\n", message.len());
    writer
        .write_all(header.as_bytes())
        .await
        .map_err(|e| e.to_string())?;
    writer
        .write_all(message.as_bytes())
        .await
        .map_err(|e| e.to_string())?;
    writer.flush().await.map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn lsp_stop(state: State<'_, LspState>, id: String) -> Result<(), String> {
    let handle = state.0.lock().await.remove(&id);
    if let Some(mut h) = handle {
        if let Some(tx) = h.kill.take() {
            let _ = tx.send(());
        }
    }
    Ok(())
}

async fn read_loop(stdout: ChildStdout, channel: Channel<LspEvent>) {
    let mut reader = BufReader::new(stdout);
    loop {
        // Headers: read lines until the blank separator line.
        let mut content_length: Option<usize> = None;
        loop {
            let mut line = String::new();
            match reader.read_line(&mut line).await {
                Ok(0) | Err(_) => return, // EOF or broken pipe
                Ok(_) => {}
            }
            let line = line.trim_end();
            if line.is_empty() {
                break;
            }
            let lower = line.to_ascii_lowercase();
            if let Some(value) = lower.strip_prefix("content-length:") {
                content_length = value.trim().parse().ok();
            }
        }

        let Some(len) = content_length else { continue };
        let mut body = vec![0u8; len];
        if reader.read_exact(&mut body).await.is_err() {
            return;
        }
        if let Ok(text) = String::from_utf8(body) {
            if channel.send(LspEvent::Message(text)).is_err() {
                return; // frontend is gone
            }
        }
    }
}

async fn stderr_loop(stderr: ChildStderr, channel: Channel<LspEvent>) {
    // Must be drained, otherwise a chatty server can block on a full pipe.
    let mut lines = BufReader::new(stderr).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        if channel.send(LspEvent::Stderr(line)).is_err() {
            return;
        }
    }
}
