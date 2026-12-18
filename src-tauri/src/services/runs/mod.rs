pub mod files;
pub mod plan;
pub mod rpc;
pub mod workflows;

use crate::services::{
    models::{ModelBroker, ModelCallControl, Registry},
    project::{ProjectServices, ProjectState},
    service_error::{
        now_ms, Actor, ChangeEvent, EventSink, RunOutcome, ServiceError, ServiceErrorCode,
    },
    storage::ensure_praide_dir,
};
use serde::{Deserialize, Serialize};

pub use plan::RunPlan;

use plan::{
    decide, load_run_decision_context, Decision, RunPlanFeedback, RunPlanKind, RunPlanPatch,
    RunPlanRun,
};

use std::{
    ffi::OsStr,
    fs::{self, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};

pub const DEFAULT_RUN_TIMEOUT: Duration = Duration::from_secs(30 * 60);
pub const DEFAULT_FINISH_GRACE: Duration = Duration::from_secs(5);
const MAX_LOG_BYTES: u64 = 5 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct RunContext {
    pub run_id: String,
    pub task_id: Option<String>,
    pub workflow: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(default)]
pub struct TaskSnapshot {
    pub task_id: String,
    pub rev: u64,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub acceptance_criteria: Option<String>,
    #[serde(default)]
    pub anchors: Vec<crate::types::task::FileAnchor>,
    #[serde(default)]
    pub linked_note_ids: Vec<String>,
    #[serde(default)]
    pub sub_tasks: Vec<TaskSnapshotSubTask>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskSnapshotSubTask {
    pub id: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

impl From<&crate::types::task::TaskItem> for TaskSnapshot {
    fn from(task: &crate::types::task::TaskItem) -> Self {
        Self {
            task_id: task.id.clone(),
            rev: task.rev,
            title: task.title.clone(),
            description: task.description.clone(),
            acceptance_criteria: task.acceptance_criteria.clone(),
            anchors: task.anchors.clone().unwrap_or_default(),
            linked_note_ids: task.linked_note_ids.clone().unwrap_or_default(),
            sub_tasks: task
                .sub_tasks
                .as_deref()
                .unwrap_or_default()
                .iter()
                .map(|subtask| TaskSnapshotSubTask {
                    id: subtask.id.clone(),
                    title: subtask.title.clone(),
                    description: subtask.description.clone(),
                })
                .collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationSummary {
    pub text: String,
    pub up_to_patch: usize,
    pub updated_at: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunRecord {
    pub run_id: String,
    #[serde(default)]
    pub task_id: Option<String>,
    pub workflow: String,
    pub source: workflows::WorkflowSource,
    pub script_hash: String,
    pub started_at: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<RunOutcome>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default)]
    pub steps: Vec<RunStep>,
    #[serde(default)]
    pub task_snapshot: TaskSnapshot,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conversation_summary: Option<ConversationSummary>,
}

pub const MAX_PATCH_STORED_TEXT_BYTES: usize = 1_000_000;
pub const MAX_CONVERSATION_SUMMARY_BYTES: usize = 100_000;

pub fn validate_record_text(
    run: Option<&RunRecord>,
    patch: Option<&files::Patch>,
) -> Result<(), ServiceError> {
    if let Some(summary) = run.and_then(|record| record.conversation_summary.as_ref()) {
        if summary.text.len() > MAX_CONVERSATION_SUMMARY_BYTES {
            return Err(ServiceError::validation(
                "Conversation summary text exceeds 100,000 bytes",
            ));
        }
    }
    if let Some(patch) = patch {
        if patch
            .input
            .as_ref()
            .is_some_and(|input| input.text.len() > MAX_PATCH_STORED_TEXT_BYTES)
        {
            return Err(ServiceError::validation(
                "Patch input text exceeds 1,000,000 bytes",
            ));
        }
        if patch.title.len() > MAX_PATCH_STORED_TEXT_BYTES
            || patch
                .summary
                .as_ref()
                .is_some_and(|text| text.len() > MAX_PATCH_STORED_TEXT_BYTES)
        {
            return Err(ServiceError::validation(
                "Patch title or summary exceeds 1,000,000 bytes",
            ));
        }
        if patch
            .result
            .as_ref()
            .and_then(|result| result.summary.as_ref())
            .is_some_and(|text| text.len() > MAX_PATCH_STORED_TEXT_BYTES)
        {
            return Err(ServiceError::validation(
                "Patch result summary exceeds 1,000,000 bytes",
            ));
        }
        for step in &patch.steps {
            if step
                .result
                .as_ref()
                .and_then(|result| result.summary.as_ref())
                .is_some_and(|text| text.len() > MAX_PATCH_STORED_TEXT_BYTES)
            {
                return Err(ServiceError::validation(
                    "Patch step result summary exceeds 1,000,000 bytes",
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod conversation_record_tests {
    use super::*;

    #[test]
    fn legacy_run_json_loads_defaults_without_rewriting() {
        let directory = tempfile::tempdir().unwrap();
        let state = crate::services::project::ProjectState::default();
        state
            .open(directory.path(), crate::services::service_error::NoopSink)
            .unwrap();
        let run_directory = directory.path().join(".praide/runs/legacy-run");
        std::fs::create_dir_all(&run_directory).unwrap();
        let legacy = br#"{"runId":"legacy-run","taskId":"task","workflow":"default","source":"project","scriptHash":"hash","startedAt":1,"endedAt":2,"outcome":"needs_review","steps":[]}"#;
        let path = run_directory.join("run.json");
        std::fs::write(&path, legacy).unwrap();

        let run = RunManager::default()
            .run_get_by_id(&state, "legacy-run")
            .unwrap();

        assert_eq!(run.task_snapshot, TaskSnapshot::default());
        assert!(run.conversation_summary.is_none());
        assert_eq!(std::fs::read(path).unwrap(), legacy);
    }

    #[test]
    fn new_record_text_caps_return_validation() {
        let mut run: RunRecord = serde_json::from_value(serde_json::json!({
            "runId": "run",
            "taskId": "task",
            "workflow": "default",
            "source": "project",
            "scriptHash": "hash",
            "startedAt": 1
        }))
        .unwrap();
        let mut patch: files::Patch = serde_json::from_value(serde_json::json!({
            "id": "patch",
            "runId": "run",
            "taskId": "task",
            "status": "running",
            "createdAt": 1
        }))
        .unwrap();

        patch.steps = vec![files::PatchStep {
            subtask_id: "subtask".into(),
            started_at: 1,
            finished_at: None,
            result: None,
            files: Vec::new(),
        }];

        patch.steps[0].result = Some(files::PatchStepResult {
            outcome: RunOutcome::NeedsReview,
            summary: Some("x".repeat(MAX_PATCH_STORED_TEXT_BYTES)),
            reason: None,
        });
        assert!(validate_record_text(None, Some(&patch)).is_ok());
        patch.steps[0].result.as_mut().unwrap().summary =
            Some("x".repeat(MAX_PATCH_STORED_TEXT_BYTES + 1));
        assert_eq!(
            validate_record_text(None, Some(&patch)).unwrap_err().code,
            ServiceErrorCode::Validation
        );

        patch.result = Some(files::PatchResult {
            outcome: files::PatchResultOutcome::NeedsReview,
            summary: Some("x".repeat(MAX_PATCH_STORED_TEXT_BYTES + 1)),
            reason: None,
        });
        assert_eq!(
            validate_record_text(None, Some(&patch)).unwrap_err().code,
            ServiceErrorCode::Validation
        );

        run.conversation_summary = Some(ConversationSummary {
            text: "x".repeat(MAX_CONVERSATION_SUMMARY_BYTES + 1),
            up_to_patch: 1,
            updated_at: 1,
        });
        assert_eq!(
            validate_record_text(Some(&run), None).unwrap_err().code,
            ServiceErrorCode::Validation
        );
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunStep {
    pub subtask_id: String,
    pub started_at: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<RunOutcome>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

pub(crate) fn recover_interrupted_runs(
    root: &Path,
    tasks: &super::task_service::TaskService,
    sink: &dyn EventSink,
) {
    let runs_directory = root.join(".praide").join("runs");
    let entries = match fs::read_dir(&runs_directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return,
        Err(error) => {
            tauri_plugin_log::log::error!(
                "Could not scan interrupted runs in {}: {error}",
                runs_directory.display()
            );
            return;
        }
    };

    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                tauri_plugin_log::log::error!(
                    "Could not inspect run directory in {}: {error}",
                    runs_directory.display()
                );
                continue;
            }
        };
        let run_directory = entry.path();
        let file_type = match entry.file_type() {
            Ok(file_type) => file_type,
            Err(error) => {
                tauri_plugin_log::log::error!(
                    "Could not inspect run directory {}: {error}",
                    run_directory.display()
                );
                continue;
            }
        };
        if !file_type.is_dir() {
            continue;
        }
        let run_path = run_directory.join("run.json");
        let bytes = match fs::read(&run_path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => {
                tauri_plugin_log::log::error!(
                    "Could not read run metadata {}: {error}",
                    run_path.display()
                );
                continue;
            }
        };
        let mut record: RunRecord = match serde_json::from_slice(&bytes) {
            Ok(record) => record,
            Err(error) => {
                tauri_plugin_log::log::error!(
                    "Skipping malformed run metadata {}: {error}",
                    run_path.display()
                );
                continue;
            }
        };
        if record.ended_at.is_some() {
            continue;
        }
        let open_steps = record
            .steps
            .iter_mut()
            .filter(|step| step.ended_at.is_none())
            .map(|step| {
                step.ended_at = Some(now_ms());
                step.outcome = Some(RunOutcome::Failed);
                step.reason = Some("interrupted".into());
                (step.subtask_id.clone(), step.summary.clone())
            })
            .collect::<Vec<_>>();
        for (subtask_id, _) in &open_steps {
            let Some(task_id) = record.task_id.as_deref() else {
                break;
            };
            if let Err(error) = tasks.set_subtask_status(
                task_id,
                subtask_id,
                crate::types::task::TaskStatus::Failed,
                Actor::System,
            ) {
                if error.code != ServiceErrorCode::NotFound {
                    tauri_plugin_log::log::error!(
                        "Could not recover interrupted subtask {subtask_id} in run {}: {error}",
                        record.run_id
                    );
                }
            }
        }
        record.ended_at = Some(now_ms());
        record.outcome = Some(RunOutcome::Failed);
        record.reason = Some("interrupted (app closed during run)".into());
        if let Err(error) = write_run_record(&run_directory, &record) {
            tauri_plugin_log::log::error!(
                "Could not recover interrupted run metadata {}: {error}",
                run_path.display()
            );
        }
        for (subtask_id, summary) in open_steps {
            let Some(task_id) = record.task_id.as_ref() else {
                break;
            };
            sink.emit(ChangeEvent::RunStep {
                run_id: record.run_id.clone(),
                task_id: task_id.clone(),
                subtask_id,
                status: crate::types::task::TaskStatus::Failed,
                summary,
                reason: Some("interrupted".into()),
            });
        }
    }
    files::recover_running_patches(root, sink);
}

#[derive(Debug, Clone)]
pub struct LaunchConfig {
    pub script: PathBuf,
    pub root: PathBuf,
    pub sdk_dir: PathBuf,
    pub run_id: String,
}

pub trait ChildProcess: Send {
    fn take_stdin(&mut self) -> Option<Box<dyn Write + Send>>;
    fn take_stdout(&mut self) -> Option<Box<dyn Read + Send>>;
    fn take_stderr(&mut self) -> Option<Box<dyn Read + Send>>;
    fn try_wait(&mut self) -> io::Result<Option<i32>>;
    fn kill(&mut self) -> io::Result<()>;
}

pub trait ChildLauncher: Send + Sync {
    /// Check that the launcher runtime (e.g. `uv`) is available without
    /// spawning a child process or touching any project files.  Returns `Ok`
    /// when the runtime can be located; returns an `io::Error` otherwise.
    fn locate(&self) -> io::Result<()>;
    fn spawn(&self, config: &LaunchConfig) -> io::Result<Box<dyn ChildProcess>>;
}

struct SystemLauncher;

fn apply_spawn_environment(command: &mut Command, config: &LaunchConfig) {
    command
        .env("PYTHONPATH", &config.sdk_dir)
        .env("PRAIDE_RUN_ID", &config.run_id)
        .env("PRAIDE_API_VERSION", "1")
        .env("PYTHONUTF8", "1");
}

fn resolve_uv() -> io::Result<PathBuf> {
    resolve_in_path_with(
        "uv",
        std::env::var_os("PATH").as_deref(),
        std::env::var_os("PATHEXT").as_deref(),
    )
}

fn resolve_in_path_with(
    name: &str,
    path: Option<&OsStr>,
    pathext: Option<&OsStr>,
) -> io::Result<PathBuf> {
    let Some(path) = path else {
        return Err(io::Error::new(io::ErrorKind::NotFound, "PATH is not set"));
    };
    let mut candidates = Vec::new();
    for directory in std::env::split_paths(path) {
        #[cfg(windows)]
        {
            let extensions = pathext
                .map(|value| value.to_string_lossy().into_owned())
                .unwrap_or_else(|| ".COM;.EXE;.BAT;.CMD".into());
            if Path::new(name).extension().is_some() {
                candidates.push(directory.join(name));
            } else {
                for extension in extensions.split(';').filter(|value| !value.is_empty()) {
                    candidates.push(directory.join(format!("{name}{extension}")));
                }
            }
        }
        #[cfg(not(windows))]
        {
            let _ = pathext;
            candidates.push(directory.join(name));
        }
    }
    for candidate in candidates {
        if candidate.is_file() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if candidate
                    .metadata()
                    .map(|metadata| metadata.permissions().mode() & 0o111 == 0)
                    .unwrap_or(true)
                {
                    continue;
                }
            }
            return Ok(candidate);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        format!("could not find {name} on PATH"),
    ))
}

fn uv_command(uv: &Path, config: &LaunchConfig) -> Command {
    let mut command = Command::new(uv);
    command
        .arg("run")
        .arg("--script")
        .arg(&config.script)
        .current_dir(&config.root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    apply_spawn_environment(&mut command, config);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    command
}

impl ChildLauncher for SystemLauncher {
    fn locate(&self) -> io::Result<()> {
        resolve_uv().map(|_| ())
    }

    fn spawn(&self, config: &LaunchConfig) -> io::Result<Box<dyn ChildProcess>> {
        let uv = resolve_uv()?;
        let mut command = uv_command(&uv, config);
        let mut child = command.spawn()?;
        #[cfg(windows)]
        let process_tree = match WindowsJob::assign(&child) {
            Ok(job) => job,
            Err(error) => {
                let _ = child.kill();
                return Err(error);
            }
        };
        #[cfg(unix)]
        let process_tree = UnixProcessGroup { id: child.id() };
        Ok(Box::new(SystemChild {
            child,
            process_tree,
        }))
    }
}

struct SystemChild {
    child: Child,
    process_tree: PlatformProcessTree,
}

#[cfg(windows)]
type PlatformProcessTree = WindowsJob;
#[cfg(unix)]
type PlatformProcessTree = UnixProcessGroup;

#[cfg(windows)]
struct WindowsJob(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
// An owned kernel handle is valid to transfer to the run waiter thread.
unsafe impl Send for WindowsJob {}

#[cfg(windows)]
impl WindowsJob {
    fn assign(child: &Child) -> io::Result<Self> {
        use std::{mem, os::windows::io::AsRawHandle, ptr};
        use windows_sys::Win32::{
            Foundation::{CloseHandle, HANDLE},
            System::JobObjects::{
                AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
                SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
                JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            },
        };

        unsafe {
            let handle = CreateJobObjectW(ptr::null(), ptr::null());
            if handle.is_null() {
                return Err(io::Error::last_os_error());
            }
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let configured = SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                &limits as *const _ as *const _,
                mem::size_of_val(&limits) as u32,
            ) != 0;
            let assigned = configured
                && AssignProcessToJobObject(handle, child.as_raw_handle() as HANDLE) != 0;
            if !assigned {
                let error = io::Error::last_os_error();
                let _ = CloseHandle(handle);
                return Err(error);
            }
            Ok(Self(handle))
        }
    }

    fn kill(&self) -> io::Result<()> {
        use windows_sys::Win32::System::JobObjects::TerminateJobObject;
        if unsafe { TerminateJobObject(self.0, 1) } == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }
}

#[cfg(windows)]
impl Drop for WindowsJob {
    fn drop(&mut self) {
        use windows_sys::Win32::Foundation::CloseHandle;
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

#[cfg(unix)]
struct UnixProcessGroup {
    id: u32,
}

#[cfg(unix)]
impl UnixProcessGroup {
    fn kill(&self) -> io::Result<()> {
        if unsafe { libc::kill(-(self.id as i32), libc::SIGKILL) } == -1 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::ESRCH) {
                return Err(error);
            }
        }
        Ok(())
    }
}

#[cfg(unix)]
impl Drop for UnixProcessGroup {
    fn drop(&mut self) {
        let _ = self.kill();
    }
}

impl ChildProcess for SystemChild {
    fn take_stdin(&mut self) -> Option<Box<dyn Write + Send>> {
        self.child.stdin.take().map(|stdin| Box::new(stdin) as _)
    }
    fn take_stdout(&mut self) -> Option<Box<dyn Read + Send>> {
        self.child.stdout.take().map(|stdout| Box::new(stdout) as _)
    }
    fn take_stderr(&mut self) -> Option<Box<dyn Read + Send>> {
        self.child.stderr.take().map(|stderr| Box::new(stderr) as _)
    }
    fn try_wait(&mut self) -> io::Result<Option<i32>> {
        self.child
            .try_wait()
            .map(|status| status.map(|value| value.code().unwrap_or(1)))
    }
    fn kill(&mut self) -> io::Result<()> {
        let tree_result = self.process_tree.kill();
        let child_result = self.child.kill();
        match (tree_result, child_result) {
            (Ok(()), _) | (_, Ok(())) => Ok(()),
            (Err(tree_error), Err(child_error)) => Err(io::Error::new(
                io::ErrorKind::Other,
                format!("process tree kill failed: {tree_error}; child kill failed: {child_error}"),
            )),
        }
    }
}

struct ManagerState {
    starting: bool,
    starting_task_id: Option<String>,
    cancel_requested: bool,
    cancel_reason: Option<String>,
    active: Option<Arc<RunControl>>,
    last: Option<RunRecord>,
}

struct ManagerInner {
    state: Mutex<ManagerState>,
    launcher: Arc<dyn ChildLauncher>,
    timeout: Duration,
    finish_grace: Duration,
    trust_data_dir: Option<PathBuf>,
    global_workflows_dir: Option<PathBuf>,
    manifest_dir: PathBuf,
    resource_dir: Option<PathBuf>,
}

struct RunControl {
    record: Arc<Mutex<RunRecord>>,
    project: Arc<ProjectServices>,
    child: Mutex<Box<dyn ChildProcess>>,
    finish: Arc<Mutex<Option<rpc::FinishRequest>>>,
    stop_reason: Mutex<Option<String>>,
    model_calls: Arc<ModelCallControl>,
    kill_requested: AtomicBool,
    finalized: AtomicBool,
    run_directory: PathBuf,
    sink: Arc<dyn EventSink>,
}

pub struct RunManager {
    inner: Arc<ManagerInner>,
}

struct RunManagerGuard(std::sync::Weak<ManagerInner>);

impl crate::services::task_service::RunGuard for RunManagerGuard {
    fn is_task_run_active(&self, task_id: &str) -> bool {
        let Some(inner) = self.0.upgrade() else {
            return false;
        };
        let state = inner
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if state.starting_task_id.as_deref() == Some(task_id) {
            return true;
        }
        state.active.as_ref().is_some_and(|active| {
            active
                .record
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .task_id
                .as_deref()
                == Some(task_id)
        })
    }

    fn is_run_active(&self, run_id: &str) -> bool {
        let Some(inner) = self.0.upgrade() else {
            return false;
        };
        let state = inner
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        state.active.as_ref().is_some_and(|active| {
            active
                .record
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .run_id
                == run_id
        })
    }
}

struct StartingGuard {
    inner: Arc<ManagerInner>,
}

impl Drop for StartingGuard {
    fn drop(&mut self) {
        let mut state = self
            .inner
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        state.starting = false;
        state.starting_task_id = None;
        if state.active.is_none() {
            state.cancel_requested = false;
            state.cancel_reason = None;
        }
    }
}

impl Drop for RunManager {
    fn drop(&mut self) {
        if let Err(error) = self.run_cancel() {
            tauri_plugin_log::log::error!(
                "Could not stop workflow during manager shutdown: {error}"
            );
        }
    }
}

impl Default for RunManager {
    fn default() -> Self {
        Self::with_options(
            Arc::new(SystemLauncher),
            DEFAULT_RUN_TIMEOUT,
            None,
            PathBuf::from(env!("CARGO_MANIFEST_DIR")),
            None,
        )
    }
}

impl RunManager {
    pub fn with_runtime_dirs(
        resource_dir: Option<PathBuf>,
        trust_data_dir: Option<PathBuf>,
    ) -> Self {
        Self::with_options(
            Arc::new(SystemLauncher),
            DEFAULT_RUN_TIMEOUT,
            trust_data_dir,
            PathBuf::from(env!("CARGO_MANIFEST_DIR")),
            resource_dir,
        )
    }

    pub fn with_options(
        launcher: Arc<dyn ChildLauncher>,
        timeout: Duration,
        trust_data_dir: Option<PathBuf>,
        manifest_dir: PathBuf,
        resource_dir: Option<PathBuf>,
    ) -> Self {
        Self::with_options_and_grace(
            launcher,
            timeout,
            DEFAULT_FINISH_GRACE,
            trust_data_dir,
            manifest_dir,
            resource_dir,
        )
    }

    pub fn with_options_and_grace(
        launcher: Arc<dyn ChildLauncher>,
        timeout: Duration,
        finish_grace: Duration,
        trust_data_dir: Option<PathBuf>,
        manifest_dir: PathBuf,
        resource_dir: Option<PathBuf>,
    ) -> Self {
        Self {
            inner: Arc::new(ManagerInner {
                state: Mutex::new(ManagerState {
                    starting: false,
                    starting_task_id: None,
                    cancel_requested: false,
                    cancel_reason: None,
                    active: None,
                    last: None,
                }),
                launcher,
                timeout,
                finish_grace,
                trust_data_dir,
                global_workflows_dir: workflows::global_workflows_dir(),
                manifest_dir,
                resource_dir,
            }),
        }
    }

    pub fn guard(&self) -> Arc<dyn crate::services::task_service::RunGuard> {
        Arc::new(RunManagerGuard(Arc::downgrade(&self.inner)))
    }

    #[cfg(test)]
    pub fn run_start_with_registry(
        &self,
        projects: &ProjectState,
        task_id: String,
        expected_rev: u64,
        registry: Arc<Registry>,
        sink: Arc<dyn EventSink>,
    ) -> Result<RunRecord, ServiceError> {
        self.run_start_with_feedback(projects, task_id, expected_rev, None, registry, sink)
    }

    pub fn run_start_with_feedback(
        &self,
        projects: &ProjectState,
        task_id: String,
        expected_rev: u64,
        feedback: Option<files::RunFeedback>,
        registry: Arc<Registry>,
        sink: Arc<dyn EventSink>,
    ) -> Result<RunRecord, ServiceError> {
        self.run_start_with_registry_hooks(
            projects,
            task_id,
            expected_rev,
            feedback,
            registry,
            sink,
            || Ok(()),
            || {},
        )
    }

    /// Start a fresh workflow without creating or changing a task.
    pub fn run_start_standalone(
        &self,
        projects: &ProjectState,
        message: String,
        registry: Arc<Registry>,
        sink: Arc<dyn EventSink>,
    ) -> Result<RunRecord, ServiceError> {
        if message.trim().is_empty() || message.len() > MAX_PATCH_STORED_TEXT_BYTES {
            return Err(ServiceError::validation(
                "Message must contain text and be at most 1,000,000 bytes",
            ));
        }
        let project = projects.services()?;
        {
            let mut state = self.lock_state()?;
            if state.active.is_some() || state.starting {
                return Err(ServiceError::new(
                    ServiceErrorCode::RunActive,
                    "A workflow run is already active",
                ));
            }
            state.starting = true;
            state.starting_task_id = None;
            state.cancel_requested = false;
            state.cancel_reason = None;
        }
        let _starting = StartingGuard {
            inner: self.inner.clone(),
        };
        let (_, workflow, sdk_dir) = self.prepare_workflow(&project)?;
        let run_id = uuid::Uuid::new_v4().to_string();
        let directory = project.root.join(".praide/runs").join(&run_id);
        ensure_praide_dir(&project.root)
            .and_then(|_| fs::create_dir_all(&directory))
            .map_err(|error| ServiceError::new(ServiceErrorCode::Io, error.to_string()))?;
        let record = RunRecord {
            run_id: run_id.clone(),
            task_id: None,
            workflow: workflow_source_label(workflow.source),
            source: workflow.source,
            script_hash: workflow.script_hash.clone(),
            started_at: now_ms(),
            ended_at: None,
            outcome: None,
            reason: None,
            summary: None,
            steps: Vec::new(),
            task_snapshot: TaskSnapshot::default(),
            conversation_summary: None,
        };
        write_run_record(&directory, &record)?;
        let input = files::PatchInput {
            kind: files::PatchInputKind::Message,
            text: message,
            task_rev: 0,
            task_hash: String::new(),
            attachments: Vec::new(),
        };
        let patch = match files::create_running_patch_for_owner(
            &project,
            &run_id,
            None,
            1,
            input,
            sink.as_ref(),
        ) {
            Ok(patch) => patch,
            Err(error) => {
                return Err(self.fail_start(
                    &project,
                    &directory,
                    record,
                    error.message,
                    error.code,
                    sink,
                ));
            }
        };
        self.launch_prepared(
            project,
            record,
            1,
            patch.attempt,
            workflow.path,
            sdk_dir,
            registry,
            sink,
            || Ok(()),
            || {},
        )
    }

    fn run_start_with_registry_hooks(
        &self,
        projects: &ProjectState,
        task_id: String,
        expected_rev: u64,
        feedback: Option<files::RunFeedback>,
        registry: Arc<Registry>,
        sink: Arc<dyn EventSink>,
        after_spawn: impl FnOnce() -> Result<(), ServiceError>,
        before_active: impl FnOnce(),
    ) -> Result<RunRecord, ServiceError> {
        let project = projects.services()?;
        {
            let mut state = self.lock_state()?;
            if state.active.is_some() || state.starting {
                return Err(ServiceError::new(
                    ServiceErrorCode::RunActive,
                    "A workflow run is already active",
                ));
            }
            state.starting = true;
            state.starting_task_id = Some(task_id.clone());
            state.cancel_requested = false;
            state.cancel_reason = None;
        }
        let _starting = StartingGuard {
            inner: self.inner.clone(),
        };
        self.start_reserved(
            project,
            task_id,
            expected_rev,
            feedback,
            registry,
            sink,
            after_spawn,
            before_active,
        )
    }

    fn start_reserved(
        &self,
        project: Arc<ProjectServices>,
        task_id: String,
        expected_rev: u64,
        feedback: Option<files::RunFeedback>,
        registry: Arc<Registry>,
        sink: Arc<dyn EventSink>,
        after_spawn: impl FnOnce() -> Result<(), ServiceError>,
        before_active: impl FnOnce(),
    ) -> Result<RunRecord, ServiceError> {
        let current_task = project.tasks.get(&task_id)?;
        if current_task.rev != expected_rev {
            return Err(ServiceError::new(
                ServiceErrorCode::StaleRev,
                "Stale revision",
            ));
        }
        let ctx = load_run_decision_context(&project, &current_task, false)?;
        let decision =
            decide(&current_task, &ctx, feedback.is_some()).map_err(ServiceError::from)?;
        let feedback = feedback
            .map(|value| files::validate_feedback(&project.root, value))
            .transpose()?;
        let (workflow, verified_workflow, sdk_dir) = self.prepare_workflow(&project)?;

        let workflow_scope = workflow_source_label(workflow.source);
        let task_hash = ctx.task_hash.clone();
        let mut task_input = files::PatchInput {
            kind: files::PatchInputKind::Task,
            text: String::new(),
            task_rev: current_task.rev,
            task_hash: task_hash.clone(),
            attachments: Vec::new(),
        };
        let (run_id, existing_patch, mut append_input, resume_journal) = match decision {
            Decision::Start => {
                let run_id = uuid::Uuid::new_v4().to_string();
                (run_id, None, Some((1, task_input.clone())), false)
            }
            Decision::Retry | Decision::Resume => {
                let record = ctx.existing_run.as_ref().ok_or_else(|| {
                    ServiceError::new(ServiceErrorCode::Corrupt, "Missing existing run")
                })?;
                let (_, last_patch) = ctx.existing_patches.last().ok_or_else(|| {
                    ServiceError::new(
                        ServiceErrorCode::Corrupt,
                        "Existing run has no patch records",
                    )
                })?;
                (
                    record.run_id.clone(),
                    Some((last_patch.clone(), false)),
                    None,
                    decision == Decision::Resume,
                )
            }
            Decision::TaskChanged => {
                let record = ctx.existing_run.as_ref().ok_or_else(|| {
                    ServiceError::new(ServiceErrorCode::Corrupt, "Missing existing run")
                })?;
                let (last_index, last_patch) = ctx.existing_patches.last().ok_or_else(|| {
                    ServiceError::new(
                        ServiceErrorCode::Corrupt,
                        "Existing run has no patch records",
                    )
                })?;
                (
                    record.run_id.clone(),
                    Some((last_patch.clone(), true)),
                    Some((*last_index + 1, task_input.clone())),
                    false,
                )
            }
            Decision::AppendFeedback => {
                let record = ctx.existing_run.as_ref().ok_or_else(|| {
                    ServiceError::new(ServiceErrorCode::Corrupt, "Missing existing run")
                })?;
                let (last_index, last_patch) = ctx.existing_patches.last().ok_or_else(|| {
                    ServiceError::new(
                        ServiceErrorCode::Corrupt,
                        "Existing run has no patch records",
                    )
                })?;
                let (text, attachments) = feedback.as_ref().ok_or_else(|| {
                    ServiceError::validation("Feedback requires text or attachments")
                })?;
                let input = files::PatchInput {
                    kind: files::PatchInputKind::Feedback,
                    text: text.clone(),
                    task_rev: current_task.rev,
                    task_hash: task_hash.clone(),
                    attachments: attachments.clone(),
                };
                (
                    record.run_id.clone(),
                    Some((last_patch.clone(), true)),
                    Some((*last_index + 1, input)),
                    false,
                )
            }
        };
        let patch_index = append_input
            .as_ref()
            .map(|(index, _)| *index)
            .or_else(|| ctx.existing_patches.last().map(|(index, _)| *index))
            .unwrap_or(1);
        let has_existing_run = ctx.existing_run.is_some();
        let ready_task = if current_task.status != crate::types::task::TaskStatus::Ready {
            project.tasks.set_status(
                &task_id,
                crate::types::task::TaskStatus::Ready,
                expected_rev,
                Actor::Ui,
            )?
        } else {
            current_task
        };
        let task = if has_existing_run {
            project
                .tasks
                .start_existing_run(&task_id, ready_task.rev, Actor::Ui)?
        } else {
            project
                .tasks
                .start_with_run(&task_id, ready_task.rev, run_id.clone(), Actor::Ui)?
        };
        task_input.task_rev = task.rev;
        if let Some((_, input)) = append_input.as_mut() {
            input.task_rev = task.rev;
        }
        let run_directory = project.root.join(".praide").join("runs").join(&run_id);
        if let Err(error) =
            ensure_praide_dir(&project.root).and_then(|_| fs::create_dir_all(&run_directory))
        {
            fail_running_task(
                &project,
                &task.id,
                &format!("Could not create run directory: {error}"),
            );
            return Err(ServiceError::new(ServiceErrorCode::Io, error.to_string()));
        }
        let record = if let Some(mut record) = ctx.existing_run {
            record.workflow = workflow_scope.clone();
            record.source = workflow.source;
            record.script_hash = workflow.script_hash.clone();
            record.started_at = now_ms();
            record.ended_at = None;
            record.outcome = None;
            record.reason = None;
            record.summary = None;
            record.steps.clear();
            record
        } else {
            RunRecord {
                run_id: run_id.clone(),
                task_id: Some(task_id.clone()),
                workflow: workflow_scope.clone(),
                source: workflow.source,
                script_hash: workflow.script_hash.clone(),
                started_at: now_ms(),
                ended_at: None,
                outcome: None,
                reason: None,
                summary: None,
                steps: Vec::new(),
                task_snapshot: TaskSnapshot::from(&task),
                conversation_summary: None,
            }
        };
        if let Err(error) = write_run_record(&run_directory, &record) {
            fail_running_task(
                &project,
                &task.id,
                &format!("Could not write run metadata: {error}"),
            );
            return Err(error);
        }
        let patch_result = if let Some((patch, append)) = existing_patch {
            if append {
                let (index, input) = append_input.ok_or_else(|| {
                    ServiceError::new(ServiceErrorCode::Corrupt, "Missing patch input")
                })?;
                files::create_running_patch_at(
                    &project,
                    &run_id,
                    &task,
                    index,
                    input,
                    sink.as_ref(),
                )
            } else {
                let retry_input = patch
                    .input
                    .as_ref()
                    .filter(|input| input.kind == files::PatchInputKind::Feedback)
                    .cloned()
                    .map(|mut input| {
                        input.task_rev = task.rev;
                        input.task_hash = task_hash.clone();
                        input
                    })
                    .unwrap_or(task_input);
                files::reopen_failed_patch(
                    &project,
                    &run_id,
                    &patch.id,
                    retry_input,
                    resume_journal,
                    sink.as_ref(),
                )
            }
        } else {
            let (index, input) = append_input.ok_or_else(|| {
                ServiceError::new(ServiceErrorCode::Corrupt, "Missing patch input")
            })?;
            files::create_running_patch_at(&project, &run_id, &task, index, input, sink.as_ref())
        };
        let patch = match patch_result {
            Ok(patch) => patch,
            Err(error) => {
                return Err(self.fail_start(
                    &project,
                    &run_directory,
                    record,
                    error.message,
                    error.code,
                    sink,
                ));
            }
        };
        // Update the run record with the verified workflow's source and script
        // hash (resolved pre-write; written here to keep the record consistent
        // with what will actually be spawned).
        let mut record = record;
        record.source = verified_workflow.source;
        record.script_hash = verified_workflow.script_hash.clone();
        if let Err(error) = write_run_record(&run_directory, &record) {
            return Err(self.fail_start(
                &project,
                &run_directory,
                record,
                format!("Could not write run metadata: {}", error.message),
                error.code,
                sink,
            ));
        }
        self.launch_prepared(
            project,
            record,
            patch_index,
            patch.attempt,
            verified_workflow.path,
            sdk_dir,
            registry,
            sink,
            after_spawn,
            before_active,
        )
    }

    fn prepare_workflow(
        &self,
        project: &ProjectServices,
    ) -> Result<(workflows::Workflow, workflows::Workflow, PathBuf), ServiceError> {
        let bundled_dir = self.bundled_workflows_dir();
        let global_dir = self.inner.global_workflows_dir.clone();
        let workflow = workflows::resolve_active_with_dirs(
            &project.root,
            self.inner.trust_data_dir.as_deref(),
            global_dir.as_deref(),
            bundled_dir.as_deref(),
        )?;
        workflows::require_trust(&project.root, &workflow)?;

        // Pre-write checks: sdk_dir, uv runtime, and re-verified workflow.
        // All of these can fail without side effects; a failure leaves the task
        // revision, status, and event history untouched.
        let sdk_dir = {
            let maybe = sdk_dir(
                cfg!(debug_assertions),
                &self.inner.manifest_dir,
                self.inner.resource_dir.as_deref(),
            );
            match maybe {
                Some(dir) if dir.is_dir() => dir,
                Some(dir) => {
                    return Err(ServiceError::new(
                        ServiceErrorCode::RuntimeUnavailable,
                        format!("Python SDK directory is unavailable: {}", dir.display()),
                    ));
                }
                None => {
                    return Err(ServiceError::new(
                        ServiceErrorCode::RuntimeUnavailable,
                        "Python SDK resource is unavailable",
                    ));
                }
            }
        };
        if let Err(error) = self.inner.launcher.locate() {
            return Err(ServiceError::new(
                ServiceErrorCode::RuntimeUnavailable,
                format!("Could not find uv: {error}"),
            ));
        }
        let verified_workflow = workflows::resolve_active_with_dirs(
            &project.root,
            self.inner.trust_data_dir.as_deref(),
            global_dir.as_deref(),
            bundled_dir.as_deref(),
        )?;
        workflows::require_trust(&project.root, &verified_workflow)?;
        if verified_workflow.source != workflow.source {
            return Err(ServiceError::new(
                ServiceErrorCode::Validation,
                "Active workflow scope changed while starting the run",
            ));
        }

        Ok((workflow, verified_workflow, sdk_dir))
    }

    fn launch_prepared(
        &self,
        project: Arc<ProjectServices>,
        record: RunRecord,
        patch_index: usize,
        attempt: u32,
        script: PathBuf,
        sdk_dir: PathBuf,
        registry: Arc<Registry>,
        sink: Arc<dyn EventSink>,
        after_spawn: impl FnOnce() -> Result<(), ServiceError>,
        before_active: impl FnOnce(),
    ) -> Result<RunRecord, ServiceError> {
        let run_id = record.run_id.clone();
        let workflow_scope = record.workflow.clone();
        let run_directory = project.root.join(".praide/runs").join(&run_id);
        let launch = LaunchConfig {
            script,
            root: project.root.clone(),
            sdk_dir,
            run_id: run_id.clone(),
        };
        let mut child = match self.inner.launcher.spawn(&launch) {
            Ok(child) => child,
            Err(error) => {
                let reason = format!("Could not start uv: {error}");
                return Err(self.fail_start(
                    &project,
                    &run_directory,
                    record,
                    reason,
                    ServiceErrorCode::RuntimeUnavailable,
                    sink,
                ));
            }
        };
        let spawn_log_bytes =
            append_spawn_log_line(&run_directory.join("run.log"), patch_index, attempt);
        if let Err(error) = after_spawn() {
            return Err(self.fail_spawned_child(
                child.as_mut(),
                &project,
                &run_directory,
                record,
                error.message,
                error.code,
                sink,
            ));
        }
        let Some(stdin) = child.take_stdin() else {
            return Err(self.fail_spawned_child(
                child.as_mut(),
                &project,
                &run_directory,
                record,
                "Workflow process has no stdin pipe".into(),
                ServiceErrorCode::RuntimeUnavailable,
                sink,
            ));
        };
        let Some(stdout) = child.take_stdout() else {
            return Err(self.fail_spawned_child(
                child.as_mut(),
                &project,
                &run_directory,
                record,
                "Workflow process has no stdout pipe".into(),
                ServiceErrorCode::RuntimeUnavailable,
                sink,
            ));
        };
        let Some(stderr) = child.take_stderr() else {
            return Err(self.fail_spawned_child(
                child.as_mut(),
                &project,
                &run_directory,
                record,
                "Workflow process has no stderr pipe".into(),
                ServiceErrorCode::RuntimeUnavailable,
                sink,
            ));
        };
        let finish = Arc::new(Mutex::new(None));
        let model_calls = Arc::new(ModelCallControl::default());
        let models = Arc::new(ModelBroker::with_default_client(
            registry,
            model_calls.clone(),
            run_directory.clone(),
        ));
        let control = Arc::new(RunControl {
            record: Arc::new(Mutex::new(record.clone())),
            project: project.clone(),
            child: Mutex::new(child),
            finish: finish.clone(),
            stop_reason: Mutex::new(None),
            model_calls,
            kill_requested: AtomicBool::new(false),
            finalized: AtomicBool::new(false),
            run_directory: run_directory.clone(),
            sink: sink.clone(),
        });
        before_active();
        let cancel_reason = {
            let mut state = self.lock_state()?;
            state.starting = false;
            state.active = Some(control.clone());
            if state.cancel_requested {
                state.cancel_requested = false;
                state.cancel_reason.take()
            } else {
                None
            }
        };
        if let Some(reason) = cancel_reason {
            if let Err(error) = terminate(&control, &reason) {
                tauri_plugin_log::log::error!(
                    "Could not terminate workflow requested during startup: {error}"
                );
            }
        }
        sink.emit(ChangeEvent::RunStarted {
            run_id: run_id.clone(),
            task_id: record.task_id.clone(),
            workflow: workflow_scope.clone(),
        });
        let rpc_context = Arc::new(rpc::RpcContext {
            run_id: record.run_id.clone(),
            task_id: record.task_id.clone(),
            workflow: workflow_scope,
            project,
            finish,
            record: control.record.clone(),
            run_directory: run_directory.clone(),
            sink: sink.clone(),
            version_mismatch: Arc::new(AtomicBool::new(false)),
            trace_path: run_directory.join("trace.jsonl"),
            trace_bytes: std::sync::atomic::AtomicU64::new(0),
            models,
        });
        spawn_rpc_reader(stdout, stdin, rpc_context, control.clone());
        spawn_log_reader(
            stderr,
            run_directory.join("run.log"),
            run_id,
            sink,
            spawn_log_bytes,
        );
        spawn_waiter(
            self.inner.clone(),
            control,
            self.inner.timeout,
            self.inner.finish_grace,
        );
        Ok(record)
    }

    fn fail_start(
        &self,
        project: &ProjectServices,
        run_directory: &Path,
        mut record: RunRecord,
        reason: String,
        code: ServiceErrorCode,
        sink: Arc<dyn EventSink>,
    ) -> ServiceError {
        if let Some(task_id) = record.task_id.as_deref() {
            fail_running_task(project, task_id, &reason);
        }
        record.ended_at = Some(now_ms());
        record.outcome = Some(RunOutcome::Failed);
        record.reason = Some(reason.clone());
        if let Err(error) = write_run_record(run_directory, &record) {
            tauri_plugin_log::log::error!("Could not persist failed run metadata: {error}");
        }
        if let Err(error) = files::finish_running_patch(
            project,
            &record.run_id,
            RunOutcome::Failed,
            Some(reason.clone()),
            None,
            sink.as_ref(),
        ) {
            tauri_plugin_log::log::error!(
                "Could not fail patch for run {}: {error}",
                record.run_id
            );
        }
        sink.emit(ChangeEvent::RunFinished {
            run_id: record.run_id.clone(),
            task_id: record.task_id.clone(),
            outcome: RunOutcome::Failed,
            reason: Some(reason.clone()),
        });
        self.inner
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .last = Some(record);
        ServiceError::new(code, reason)
    }

    fn fail_spawned_child(
        &self,
        child: &mut dyn ChildProcess,
        project: &ProjectServices,
        run_directory: &Path,
        record: RunRecord,
        reason: String,
        code: ServiceErrorCode,
        sink: Arc<dyn EventSink>,
    ) -> ServiceError {
        if let Err(error) = child.kill() {
            tauri_plugin_log::log::error!(
                "Could not kill workflow process after startup failure: {error}"
            );
        }
        self.fail_start(project, run_directory, record, reason, code, sink)
    }

    pub fn run_cancel(&self) -> Result<(), ServiceError> {
        let control = {
            let mut state = self.lock_state()?;
            if state.starting {
                state.cancel_requested = true;
                state.cancel_reason = Some("cancelled".into());
            }
            state.active.clone()
        };
        if let Some(control) = control {
            terminate(&control, "cancelled")?;
        }
        Ok(())
    }

    pub fn cancel_for_project_change(&self, reason: &str) -> Result<(), ServiceError> {
        let control = {
            let mut state = self.lock_state()?;
            if state.starting {
                state.cancel_requested = true;
                state.cancel_reason = Some(reason.to_owned());
            }
            state.active.clone()
        };
        if let Some(control) = control {
            terminate(&control, reason)?;
        }
        Ok(())
    }

    pub fn run_plan(
        &self,
        projects: &ProjectState,
        task_id: &str,
    ) -> Result<RunPlan, ServiceError> {
        let project = projects.services()?;
        let active_run = {
            let state = self.lock_state()?;
            state.active.is_some() || state.starting
        };
        let task = project.tasks.get(task_id)?;
        let ctx = load_run_decision_context(&project, &task, active_run)?;
        let last_patch = ctx
            .existing_patches
            .last()
            .map(|(index, patch)| RunPlanPatch {
                id: patch.id.clone(),
                index: *index,
                status: patch.status,
                attempt: patch.attempt,
                journaled: ctx.last_patch_journaled,
            });
        let stale = ctx
            .existing_patches
            .last()
            .and_then(|(_, patch)| patch.input.as_ref())
            .is_some_and(|input| !input.task_hash.is_empty() && input.task_hash != ctx.task_hash);
        let run = match decide(&task, &ctx, false) {
            Ok(decision) => RunPlanRun {
                allowed: true,
                kind: Some(match decision {
                    Decision::Start => RunPlanKind::Start,
                    Decision::Retry => RunPlanKind::Retry,
                    Decision::Resume => RunPlanKind::Resume,
                    Decision::TaskChanged => RunPlanKind::TaskChanged,
                    Decision::AppendFeedback => {
                        unreachable!(
                            "decide with feedback_present=false never returns AppendFeedback"
                        )
                    }
                }),
                blocker: None,
            },
            Err(blocker) => RunPlanRun {
                allowed: false,
                kind: None,
                blocker: Some(blocker),
            },
        };
        let feedback = match decide(&task, &ctx, true) {
            Ok(_) => RunPlanFeedback {
                allowed: true,
                blocker: None,
            },
            Err(blocker) => RunPlanFeedback {
                allowed: false,
                blocker: Some(blocker),
            },
        };
        Ok(RunPlan {
            task_id: task.id,
            task_rev: task.rev,
            patch_count: ctx.existing_patches.len(),
            last_patch,
            stale,
            run,
            feedback,
        })
    }

    pub fn run_get(&self) -> Result<Option<RunRecord>, ServiceError> {
        let state = self.lock_state()?;
        if let Some(active) = &state.active {
            return Ok(Some(
                active
                    .record
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .clone(),
            ));
        }
        Ok(state.last.clone())
    }

    pub fn run_get_by_id(
        &self,
        projects: &ProjectState,
        run_id: &str,
    ) -> Result<RunRecord, ServiceError> {
        validate_run_id(run_id)?;
        {
            let state = self.lock_state()?;
            if let Some(active) = &state.active {
                let record = active
                    .record
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .clone();
                if record.run_id == run_id {
                    return Ok(record);
                }
            }
        }

        let project = projects.services()?;
        let path = project
            .root
            .join(".praide")
            .join("runs")
            .join(run_id)
            .join("run.json");
        let bytes = fs::read(&path).map_err(|error| {
            let code = if error.kind() == io::ErrorKind::NotFound {
                ServiceErrorCode::NotFound
            } else {
                ServiceErrorCode::Io
            };
            ServiceError::new(code, error.to_string())
        })?;
        let record: RunRecord = serde_json::from_slice(&bytes)
            .map_err(|error| ServiceError::new(ServiceErrorCode::Corrupt, error.to_string()))?;
        if record.run_id != run_id {
            return Err(ServiceError::new(
                ServiceErrorCode::Corrupt,
                "run id does not match directory name",
            ));
        }
        Ok(record)
    }

    pub fn run_list(
        &self,
        projects: &ProjectState,
        limit: u32,
    ) -> Result<Vec<RunRecord>, ServiceError> {
        let project = projects.services()?;
        let runs_directory = project.root.join(".praide").join("runs");
        let entries = match fs::read_dir(&runs_directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(ServiceError::new(ServiceErrorCode::Io, error.to_string())),
        };
        let mut records = Vec::new();
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    tauri_plugin_log::log::error!(
                        "Could not inspect run directory in {}: {error}",
                        runs_directory.display()
                    );
                    continue;
                }
            };
            if !matches!(entry.file_type(), Ok(file_type) if file_type.is_dir()) {
                continue;
            }
            let run_path = entry.path().join("run.json");
            let bytes = match fs::read(&run_path) {
                Ok(bytes) => bytes,
                Err(error) => {
                    tauri_plugin_log::log::error!(
                        "Could not read run metadata {}: {error}",
                        run_path.display()
                    );
                    continue;
                }
            };
            match serde_json::from_slice::<RunRecord>(&bytes) {
                Ok(record) => records.push(record),
                Err(error) => tauri_plugin_log::log::error!(
                    "Skipping malformed run metadata {}: {error}",
                    run_path.display()
                ),
            }
        }
        records.sort_by(|left, right| {
            right
                .started_at
                .cmp(&left.started_at)
                .then_with(|| left.run_id.cmp(&right.run_id))
        });
        records.truncate(limit.clamp(1, 50) as usize);
        Ok(records)
    }

    pub fn run_delete(
        &self,
        projects: &ProjectState,
        run_id: &str,
        sink: Arc<dyn EventSink>,
    ) -> Result<(), ServiceError> {
        validate_run_id(run_id)?;
        {
            let state = self.lock_state()?;
            if state.starting
                || state.active.as_ref().is_some_and(|active| {
                    active
                        .record
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .run_id
                        == run_id
                })
            {
                return Err(ServiceError::new(
                    ServiceErrorCode::RunActive,
                    "Cannot delete a run while a workflow is starting or active",
                ));
            }
        }

        let record = self.run_get_by_id(projects, run_id)?;
        let project = projects.services()?;
        let run_directory = project.root.join(".praide").join("runs").join(run_id);
        let journaled_patches = files::journaled_patch_ids(&run_directory)?;
        if !journaled_patches.is_empty() {
            return Err(ServiceError::new(
                ServiceErrorCode::PatchConflict,
                format!(
                    "Cannot delete run while patches have journals: {}",
                    journaled_patches.join(", ")
                ),
            ));
        }
        fs::remove_dir_all(&run_directory).map_err(|error| {
            let code = if error.kind() == io::ErrorKind::NotFound {
                ServiceErrorCode::NotFound
            } else {
                ServiceErrorCode::Io
            };
            ServiceError::new(code, error.to_string())
        })?;

        {
            let mut state = self.lock_state()?;
            if state
                .last
                .as_ref()
                .is_some_and(|last| last.run_id == run_id)
            {
                state.last = None;
            }
        }
        let task_cleanup = record.task_id.as_deref().map_or(Ok(()), |task_id| {
            project
                .tasks
                .remove_run_reference(task_id, run_id)
                .map(|_| ())
        });
        sink.emit(ChangeEvent::RunDeleted(run_id.to_owned()));
        task_cleanup
    }

    pub fn run_log(
        &self,
        projects: &ProjectState,
        run_id: &str,
        max_lines: u32,
    ) -> Result<Vec<String>, ServiceError> {
        validate_run_id(run_id)?;
        let project = projects.services()?;
        let log_path = project
            .root
            .join(".praide")
            .join("runs")
            .join(run_id)
            .join("run.log");
        match read_log_tail(&log_path, max_lines.clamp(1, 2000)) {
            Ok(lines) => Ok(lines),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(error) => Err(ServiceError::new(ServiceErrorCode::Io, error.to_string())),
        }
    }

    pub fn patch_list(
        &self,
        projects: &ProjectState,
        run_id: Option<&str>,
        task_id: Option<&str>,
    ) -> Result<Vec<crate::services::runs::files::PatchSummary>, ServiceError> {
        if run_id.is_some() && task_id.is_some() {
            return Err(ServiceError::validation("give either runId or taskId"));
        }
        if let Some(task_id) = task_id {
            let project = projects.services()?;
            if let Err(error) = project.tasks.get(task_id) {
                if error.code == ServiceErrorCode::Validation {
                    return Err(error);
                }
            }
            let runs_directory = project.root.join(".praide").join("runs");
            let entries = match fs::read_dir(&runs_directory) {
                Ok(entries) => entries,
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
                Err(error) => {
                    return Err(ServiceError::new(ServiceErrorCode::Io, error.to_string()))
                }
            };
            let mut patches = Vec::new();
            for entry in entries.flatten() {
                if !matches!(entry.file_type(), Ok(file_type) if file_type.is_dir()) {
                    continue;
                }
                let run_id = entry.file_name().to_string_lossy().into_owned();
                let run_path = entry.path().join("run.json");
                let bytes = match fs::read(&run_path) {
                    Ok(bytes) => bytes,
                    Err(_) => {
                        tauri_plugin_log::log::warn!(
                            "Skipping unreadable run record for run {run_id}"
                        );
                        continue;
                    }
                };
                let record = match serde_json::from_slice::<RunRecord>(&bytes) {
                    Ok(record) => record,
                    Err(_) => {
                        tauri_plugin_log::log::warn!(
                            "Skipping malformed run record for run {run_id}"
                        );
                        continue;
                    }
                };
                if record.task_id.as_deref() == Some(task_id) {
                    patches.extend(crate::services::runs::files::patch_list(&project, &run_id)?);
                }
            }
            patches.sort_by(|left, right| {
                right
                    .created_at
                    .cmp(&left.created_at)
                    .then_with(|| right.id.cmp(&left.id))
            });
            return Ok(patches);
        }
        let run_id = match run_id {
            Some(run_id) => run_id.to_string(),
            None => {
                let state = self.lock_state()?;
                if let Some(active) = &state.active {
                    active
                        .record
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .run_id
                        .clone()
                } else if let Some(last) = &state.last {
                    last.run_id.clone()
                } else {
                    return Ok(Vec::new());
                }
            }
        };
        let project = projects.services()?;
        crate::services::runs::files::patch_list(&project, &run_id)
    }

    pub fn patch_get(
        &self,
        projects: &ProjectState,
        run_id: &str,
        patch_id: &str,
    ) -> Result<crate::services::runs::files::Patch, ServiceError> {
        crate::services::runs::files::patch_get(projects.services()?.as_ref(), run_id, patch_id)
    }

    pub fn patch_view(
        &self,
        projects: &ProjectState,
        run_id: &str,
        patch_id: &str,
    ) -> Result<crate::services::runs::files::PatchView, ServiceError> {
        crate::services::runs::files::patch_view(projects.services()?.as_ref(), run_id, patch_id)
    }

    pub fn patch_thinking(
        &self,
        projects: &ProjectState,
        run_id: &str,
        patch_id: &str,
        offset: u64,
    ) -> Result<crate::services::runs::files::PatchThinkingChunk, ServiceError> {
        crate::services::runs::files::read_patch_thinking(
            projects.services()?.as_ref(),
            run_id,
            patch_id,
            offset,
        )
    }

    pub fn patch_discard(
        &self,
        projects: &ProjectState,
        run_id: &str,
        patch_id: &str,
        force: bool,
        sink: Arc<dyn EventSink>,
    ) -> Result<crate::services::runs::files::PatchSummary, ServiceError> {
        crate::services::runs::files::patch_discard(
            projects.services()?.as_ref(),
            run_id,
            patch_id,
            force,
            sink.as_ref(),
        )
    }

    pub fn patch_apply(
        &self,
        projects: &ProjectState,
        run_id: &str,
        patch_id: &str,
        sink: Arc<dyn EventSink>,
    ) -> Result<crate::services::runs::files::PatchSummary, ServiceError> {
        crate::services::runs::files::patch_apply(
            projects.services()?.as_ref(),
            run_id,
            patch_id,
            sink.as_ref(),
        )
    }

    pub fn workflow_status(
        &self,
        projects: &ProjectState,
    ) -> Result<workflows::WorkflowStatus, ServiceError> {
        let project = projects.services()?;
        workflows::workflow_status_with_dirs(
            &project.root,
            self.inner.trust_data_dir.as_deref(),
            self.inner.global_workflows_dir.as_deref(),
            self.bundled_workflows_dir().as_deref(),
        )
    }

    pub fn workflow_choose(
        &self,
        projects: &ProjectState,
        scope: &str,
    ) -> Result<(), ServiceError> {
        let project = projects.services()?;
        workflows::workflow_choose(
            &project.root,
            scope,
            self.inner.trust_data_dir.as_deref(),
            self.inner.global_workflows_dir.as_deref(),
        )
    }

    pub fn workflow_choice_clear(&self, projects: &ProjectState) -> Result<(), ServiceError> {
        let project = projects.services()?;
        workflows::workflow_choice_clear(&project.root, self.inner.trust_data_dir.as_deref())
    }

    pub fn workflow_make_global(
        &self,
        projects: &ProjectState,
        replace: Option<bool>,
    ) -> Result<workflows::WorkflowMadeGlobal, ServiceError> {
        let project = projects.services()?;
        {
            let state = self.lock_state()?;
            if state.starting || state.active.is_some() {
                return Err(ServiceError::new(
                    ServiceErrorCode::RunActive,
                    "Cannot copy workflows while a workflow is starting or active",
                ));
            }
        }
        workflows::workflow_make_global(
            &project.root,
            self.inner.trust_data_dir.as_deref(),
            self.inner.global_workflows_dir.as_deref(),
            replace,
        )
    }

    pub fn workflow_templates(&self) -> Result<Vec<workflows::WorkflowTemplate>, ServiceError> {
        let sdk_dir = sdk_dir(
            cfg!(debug_assertions),
            &self.inner.manifest_dir,
            self.inner.resource_dir.as_deref(),
        )
        .ok_or_else(|| {
            ServiceError::new(
                ServiceErrorCode::RuntimeUnavailable,
                "Python SDK resource is unavailable",
            )
        })?;
        workflows::workflow_templates(&sdk_dir)
    }

    pub fn workflow_template_get(&self, id: &str) -> Result<String, ServiceError> {
        let sdk_dir = sdk_dir(
            cfg!(debug_assertions),
            &self.inner.manifest_dir,
            self.inner.resource_dir.as_deref(),
        )
        .ok_or_else(|| {
            ServiceError::new(
                ServiceErrorCode::RuntimeUnavailable,
                "Python SDK resource is unavailable",
            )
        })?;
        workflows::workflow_template_get(&sdk_dir, id)
    }

    pub fn workflow_create(
        &self,
        projects: &ProjectState,
        scope: &str,
        template: &str,
    ) -> Result<workflows::WorkflowCreated, ServiceError> {
        if !matches!(scope, "project" | "global") {
            return Err(ServiceError::validation("scope must be project or global"));
        }
        let project_root = if scope == "project" {
            let project = projects.services()?;
            ensure_praide_dir(&project.root)
                .map_err(|error| ServiceError::new(ServiceErrorCode::Io, error.to_string()))?;
            project.root.clone()
        } else {
            PathBuf::new()
        };
        let sdk_dir = sdk_dir(
            cfg!(debug_assertions),
            &self.inner.manifest_dir,
            self.inner.resource_dir.as_deref(),
        )
        .ok_or_else(|| {
            ServiceError::new(
                ServiceErrorCode::RuntimeUnavailable,
                "Python SDK resource is unavailable",
            )
        })?;
        let global_dir = self.inner.global_workflows_dir.clone();
        let created = workflows::create_workflow(
            &project_root,
            scope,
            template,
            &sdk_dir,
            global_dir.as_deref(),
            self.bundled_workflows_dir().as_deref(),
        )?;
        if scope == "project" {
            workflows::workflow_choice_clear(&project_root, self.inner.trust_data_dir.as_deref())?;
        }
        Ok(created)
    }

    pub fn workspace_trust_status(
        &self,
        projects: &ProjectState,
    ) -> Result<workflows::WorkflowTrustStatus, ServiceError> {
        let project = projects.services()?;
        workflows::trust_status(&project.root, self.inner.trust_data_dir.as_deref())
    }

    pub fn workspace_trust(&self, projects: &ProjectState, hash: &str) -> Result<(), ServiceError> {
        let project = projects.services()?;
        workflows::trust(&project.root, hash, self.inner.trust_data_dir.as_deref())
    }

    pub fn workspace_trust_revoke(&self, projects: &ProjectState) -> Result<(), ServiceError> {
        let project = projects.services()?;
        workflows::revoke(&project.root, self.inner.trust_data_dir.as_deref())
    }

    fn bundled_workflows_dir(&self) -> Option<PathBuf> {
        workflows::bundled_workflows_dir(
            cfg!(debug_assertions),
            &self.inner.manifest_dir,
            self.inner.resource_dir.as_deref(),
        )
    }

    fn lock_state(&self) -> Result<std::sync::MutexGuard<'_, ManagerState>, ServiceError> {
        Ok(self
            .inner
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner()))
    }
}

pub fn sdk_dir(
    debug_build: bool,
    manifest_dir: &Path,
    resource_dir: Option<&Path>,
) -> Option<PathBuf> {
    if debug_build && !(cfg!(test) && resource_dir.is_some()) {
        Some(manifest_dir.join("..").join("sdk").join("python"))
    } else {
        resource_dir.map(|directory| directory.join("sdk").join("python"))
    }
}

fn workflow_source_label(source: workflows::WorkflowSource) -> String {
    match source {
        workflows::WorkflowSource::Project => "project",
        workflows::WorkflowSource::Global => "global",
        workflows::WorkflowSource::Bundled => "bundled",
    }
    .into()
}

fn validate_run_id(run_id: &str) -> Result<(), ServiceError> {
    if (1..=64).contains(&run_id.len())
        && run_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    {
        Ok(())
    } else {
        Err(ServiceError::validation(
            "Run id must match [A-Za-z0-9-]{1,64}",
        ))
    }
}

fn task_run_record(
    project: &ProjectServices,
    task: &crate::types::task::TaskItem,
) -> Result<Option<RunRecord>, ServiceError> {
    let Some(run_id) = task.runs.as_ref().and_then(|runs| runs.last()) else {
        return Ok(None);
    };
    validate_run_id(run_id)?;
    let path = project
        .root
        .join(".praide")
        .join("runs")
        .join(run_id)
        .join("run.json");
    let bytes = fs::read(&path).map_err(|error| {
        let code = if error.kind() == io::ErrorKind::NotFound {
            ServiceErrorCode::NotFound
        } else {
            ServiceErrorCode::Io
        };
        ServiceError::new(code, error.to_string())
    })?;
    let record: RunRecord = serde_json::from_slice(&bytes)
        .map_err(|error| ServiceError::new(ServiceErrorCode::Corrupt, error.to_string()))?;
    if record.run_id != *run_id || record.task_id.as_deref() != Some(task.id.as_str()) {
        return Err(ServiceError::new(
            ServiceErrorCode::Corrupt,
            "Task run reference does not match its run record",
        ));
    }
    Ok(Some(record))
}

fn read_log_tail(path: &Path, max_lines: u32) -> io::Result<Vec<String>> {
    const BLOCK_SIZE: u64 = 8192;

    let mut file = fs::File::open(path)?;
    let end = file.seek(SeekFrom::End(0))?;
    if end == 0 {
        return Ok(Vec::new());
    }

    let mut scan_end = end;
    let mut last_byte = [0];
    file.seek(SeekFrom::Start(end - 1))?;
    file.read_exact(&mut last_byte)?;
    if last_byte[0] == b'\n' {
        scan_end -= 1;
    }

    let mut start = 0;
    let mut cursor = scan_end;
    let mut delimiters = 0;
    let wanted = max_lines.clamp(1, 2000);
    let mut block = vec![0; BLOCK_SIZE as usize];
    while cursor > 0 && delimiters < wanted {
        let block_start = cursor.saturating_sub(BLOCK_SIZE);
        let block_len = (cursor - block_start) as usize;
        file.seek(SeekFrom::Start(block_start))?;
        file.read_exact(&mut block[..block_len])?;
        for (index, byte) in block[..block_len].iter().enumerate().rev() {
            if *byte == b'\n' {
                delimiters += 1;
                if delimiters == wanted {
                    start = block_start + index as u64 + 1;
                    break;
                }
            }
        }
        if delimiters == wanted {
            break;
        }
        cursor = block_start;
    }

    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::with_capacity((end - start) as usize);
    file.take(end - start).read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes)
        .lines()
        .map(str::to_owned)
        .collect())
}

fn write_run_record(directory: &Path, record: &RunRecord) -> Result<(), ServiceError> {
    validate_record_text(Some(record), None)?;
    fs::create_dir_all(directory)
        .map_err(|error| ServiceError::new(ServiceErrorCode::Io, error.to_string()))?;
    files::atomic_json(&directory.join("run.json"), record)
}

fn fail_running_task(project: &ProjectServices, task_id: &str, reason: &str) {
    match project.tasks.get(task_id) {
        Ok(task) if task.status == crate::types::task::TaskStatus::Running => {
            if let Err(error) = project.tasks.set_status(
                task_id,
                crate::types::task::TaskStatus::Failed,
                task.rev,
                Actor::System,
            ) {
                tauri_plugin_log::log::error!(
                    "Could not fail task {task_id} after run start error ({reason}): {error}"
                );
            }
        }
        Ok(_) => {}
        Err(error) => tauri_plugin_log::log::error!(
            "Could not read task {task_id} after run start error ({reason}): {error}"
        ),
    }
}

fn terminate(control: &RunControl, reason: &str) -> Result<(), ServiceError> {
    control.model_calls.cancel();
    let mut stop_reason = control
        .stop_reason
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    if stop_reason.is_none() {
        *stop_reason = Some(reason.to_owned());
    }
    drop(stop_reason);
    if !control.kill_requested.swap(true, Ordering::SeqCst) {
        let result = {
            let mut child = control
                .child
                .lock()
                .map_err(|error| ServiceError::new(ServiceErrorCode::Io, error.to_string()))?;
            match child.kill() {
                Ok(()) => Ok(()),
                Err(kill_error) => match child.try_wait() {
                    Ok(Some(_)) => Ok(()),
                    Ok(None) => Err(kill_error),
                    Err(wait_error) => Err(io::Error::new(
                        io::ErrorKind::Other,
                        format!("kill failed: {kill_error}; wait failed: {wait_error}"),
                    )),
                },
            }
        };
        if let Err(error) = result {
            control.kill_requested.store(false, Ordering::SeqCst);
            return Err(ServiceError::new(ServiceErrorCode::Io, error.to_string()));
        }
    }
    Ok(())
}

fn spawn_rpc_reader(
    mut stdout: Box<dyn Read + Send>,
    stdin: Box<dyn Write + Send>,
    context: Arc<rpc::RpcContext>,
    control: Arc<RunControl>,
) {
    let stdin = Arc::new(Mutex::new(stdin));
    thread::spawn(move || {
        let mut lines = rpc::LineBuffer::default();
        let mut bytes = [0u8; 8192];
        loop {
            let size = match stdout.read(&mut bytes) {
                Ok(0) => break,
                Ok(size) => size,
                Err(error) => {
                    tauri_plugin_log::log::error!("Workflow RPC stdout read failed: {error}");
                    let _ = terminate(&control, "RPC transport error");
                    break;
                }
            };
            for line in rpc::split_lines(&mut lines, &bytes[..size]) {
                if let Ok(line) = &line {
                    if rpc::is_stream_progress_request(line) {
                        let line = line.clone();
                        let context = context.clone();
                        let stdin = stdin.clone();
                        let control = control.clone();
                        thread::spawn(move || {
                            let progress_writer = |message| {
                                if let Err(error) = write_rpc_message(&stdin, message) {
                                    tauri_plugin_log::log::error!(
                                        "Workflow RPC progress write failed: {error}"
                                    );
                                    let _ = terminate(&control, "RPC transport error");
                                }
                            };
                            let response =
                                rpc::handle_line_with_progress(&context, &line, &progress_writer);
                            if let Err(error) = write_rpc_message(&stdin, response) {
                                tauri_plugin_log::log::error!(
                                    "Workflow RPC response write failed: {error}"
                                );
                                let _ = terminate(&control, "RPC transport error");
                            }
                            if context.version_mismatch.load(Ordering::SeqCst) {
                                let _ = terminate(&control, "SDK API version mismatch");
                            }
                        });
                        continue;
                    }
                }
                let response = match line {
                    Ok(line) => rpc::handle_line(&context, &line),
                    Err(response) => {
                        rpc::append_trace(
                            &context.trace_path,
                            None,
                            None,
                            &response,
                            0,
                            &context.trace_bytes,
                        );
                        response
                    }
                };
                if let Err(error) = write_rpc_message(&stdin, response) {
                    tauri_plugin_log::log::error!("Workflow RPC stdin write failed: {error}");
                    let _ = terminate(&control, "RPC transport error");
                    break;
                }
                if context.version_mismatch.load(Ordering::SeqCst) {
                    let _ = terminate(&control, "SDK API version mismatch");
                    break;
                }
            }
        }
    });
}

fn write_rpc_message(
    stdin: &Arc<Mutex<Box<dyn Write + Send>>>,
    message: serde_json::Value,
) -> io::Result<()> {
    let encoded = serde_json::to_vec(&message)
        .map_err(|error| io::Error::new(io::ErrorKind::Other, error.to_string()))?;
    stdin
        .lock()
        .map_err(|error| io::Error::new(io::ErrorKind::Other, error.to_string()))
        .and_then(|mut writer| {
            writer.write_all(&encoded)?;
            writer.write_all(b"\n")?;
            writer.flush()
        })
}

fn spawn_log_reader(
    mut stderr: Box<dyn Read + Send>,
    log_path: PathBuf,
    run_id: String,
    sink: Arc<dyn EventSink>,
    mut logged_bytes: u64,
) {
    thread::spawn(move || {
        let mut log = match OpenOptions::new().create(true).append(true).open(&log_path) {
            Ok(file) => Some(file),
            Err(error) => {
                tauri_plugin_log::log::error!("Could not create workflow log: {error}");
                None
            }
        };
        let mut pending = Vec::new();
        let mut batch_started = Instant::now();
        let mut partial = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            let size = match stderr.read(&mut chunk) {
                Ok(0) => break,
                Ok(size) => size,
                Err(error) => {
                    tauri_plugin_log::log::error!("Workflow stderr read failed: {error}");
                    break;
                }
            };
            let raw = &chunk[..size];
            if let Some(file) = log.as_mut() {
                let remaining = MAX_LOG_BYTES.saturating_sub(logged_bytes) as usize;
                let take = raw.len().min(remaining);
                if take > 0 {
                    if let Err(error) = file.write_all(&raw[..take]) {
                        tauri_plugin_log::log::error!("Could not append workflow log: {error}");
                        log = None;
                    } else {
                        logged_bytes += take as u64;
                    }
                }
            }
            for byte in raw {
                if *byte == b'\n' {
                    if partial.last() == Some(&b'\r') {
                        partial.pop();
                    }
                    pending.push(String::from_utf8_lossy(&partial).into_owned());
                    partial.clear();
                } else {
                    if partial.len() < MAX_LOG_BYTES as usize {
                        partial.push(*byte);
                    }
                }
            }
            if batch_started.elapsed() >= Duration::from_millis(200) && !pending.is_empty() {
                sink.emit(ChangeEvent::RunLog {
                    run_id: run_id.clone(),
                    lines: std::mem::take(&mut pending),
                });
                batch_started = Instant::now();
            }
        }
        if !partial.is_empty() {
            pending.push(String::from_utf8_lossy(&partial).into_owned());
        }
        if !pending.is_empty() {
            let interval = Duration::from_millis(200);
            if let Some(remaining) = interval.checked_sub(batch_started.elapsed()) {
                thread::sleep(remaining);
            }
            sink.emit(ChangeEvent::RunLog {
                run_id,
                lines: pending,
            });
        }
    });
}

fn append_spawn_log_line(log_path: &Path, patch_index: usize, attempt: u32) -> u64 {
    let line = format!("spawn patch {patch_index} attempt {attempt}\n");
    let mut file = match OpenOptions::new().create(true).append(true).open(log_path) {
        Ok(file) => file,
        Err(error) => {
            tauri_plugin_log::log::error!("Could not write workflow spawn log line: {error}");
            return 0;
        }
    };
    let size_before = match file.metadata() {
        Ok(metadata) => metadata.len(),
        Err(error) => {
            tauri_plugin_log::log::error!("Could not inspect workflow log size: {error}");
            return 0;
        }
    };
    let write_result = file.write_all(line.as_bytes());
    if let Err(error) = write_result {
        tauri_plugin_log::log::error!("Could not write workflow spawn log line: {error}");
    }
    match file.metadata() {
        Ok(metadata) => metadata.len().saturating_sub(size_before),
        Err(error) => {
            tauri_plugin_log::log::error!(
                "Could not inspect workflow log after spawn line: {error}"
            );
            line.len() as u64
        }
    }
}

fn spawn_waiter(
    inner: Arc<ManagerInner>,
    control: Arc<RunControl>,
    timeout: Duration,
    finish_grace: Duration,
) {
    thread::spawn(move || {
        let started = Instant::now();
        let mut finish_deadline = None;
        let exit_code = loop {
            let finish_received = control
                .finish
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .is_some();
            if finish_received && finish_deadline.is_none() {
                finish_deadline = Some(Instant::now() + finish_grace);
            }
            let stop_reason = control
                .stop_reason
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .clone();
            if let Some(reason) = stop_reason {
                if !control.kill_requested.load(Ordering::SeqCst) {
                    if let Err(error) = terminate(&control, &reason) {
                        tauri_plugin_log::log::error!("Could not terminate workflow: {error}");
                    }
                }
            } else if let Some(deadline) = finish_deadline {
                if Instant::now() >= deadline && !control.kill_requested.load(Ordering::SeqCst) {
                    if let Err(error) = kill_process_tree(&control) {
                        tauri_plugin_log::log::error!(
                            "Could not terminate workflow after run.finish: {error}"
                        );
                    }
                }
            } else if started.elapsed() >= timeout {
                if let Err(error) = terminate(&control, "timeout") {
                    tauri_plugin_log::log::error!(
                        "Could not terminate timed-out workflow: {error}"
                    );
                }
            }
            let wait_result = match control.child.lock() {
                Ok(mut child) => child.try_wait(),
                Err(error) => Err(io::Error::new(io::ErrorKind::Other, error.to_string())),
            };
            match wait_result {
                Ok(Some(code)) => break code,
                Ok(None) => {}
                Err(error) => {
                    tauri_plugin_log::log::error!("Could not wait for workflow process: {error}");
                    let _ = terminate(&control, &format!("process wait failed: {error}"));
                    break 1;
                }
            }
            thread::sleep(Duration::from_millis(50));
        };
        finalize(&inner, &control, exit_code);
    });
}

fn kill_process_tree(control: &RunControl) -> Result<(), ServiceError> {
    control.model_calls.cancel();
    if control.kill_requested.swap(true, Ordering::SeqCst) {
        return Ok(());
    }
    let result = {
        let mut child = control
            .child
            .lock()
            .map_err(|error| ServiceError::new(ServiceErrorCode::Io, error.to_string()))?;
        match child.kill() {
            Ok(()) => Ok(()),
            Err(kill_error) => match child.try_wait() {
                Ok(Some(_)) => Ok(()),
                Ok(None) => Err(kill_error),
                Err(wait_error) => Err(io::Error::new(
                    io::ErrorKind::Other,
                    format!("kill failed: {kill_error}; wait failed: {wait_error}"),
                )),
            },
        }
    };
    result.map_err(|error| {
        control.kill_requested.store(false, Ordering::SeqCst);
        ServiceError::new(ServiceErrorCode::Io, error.to_string())
    })
}

fn finalize(inner: &ManagerInner, control: &Arc<RunControl>, exit_code: i32) {
    if control.finalized.swap(true, Ordering::SeqCst) {
        return;
    }
    finalize_after_guard(inner, control, exit_code);
}

#[cfg(test)]
impl RunManager {
    pub fn run_start(
        &self,
        projects: &ProjectState,
        task_id: String,
        expected_rev: u64,
        sink: Arc<dyn EventSink>,
    ) -> Result<RunRecord, ServiceError> {
        self.run_start_with_registry(
            projects,
            task_id,
            expected_rev,
            Arc::new(Registry::default()),
            sink,
        )
    }

    fn run_start_with_hooks(
        &self,
        projects: &ProjectState,
        task_id: String,
        expected_rev: u64,
        sink: Arc<dyn EventSink>,
        after_spawn: impl FnOnce() -> Result<(), ServiceError>,
        before_active: impl FnOnce(),
    ) -> Result<RunRecord, ServiceError> {
        self.run_start_with_registry_hooks(
            projects,
            task_id,
            expected_rev,
            None,
            Arc::new(Registry::default()),
            sink,
            after_spawn,
            before_active,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::runs::plan::{task_hash, RunPlanBlockerReason};

    #[test]
    fn spawn_environment_has_utf8_and_rpc_values() {
        let config = LaunchConfig {
            script: PathBuf::from("main.py"),
            root: PathBuf::from("."),
            sdk_dir: PathBuf::from("sdk/python"),
            run_id: "run-test".into(),
        };
        let mut command = Command::new("uv");
        apply_spawn_environment(&mut command, &config);
        let env = command.get_envs().collect::<Vec<_>>();
        let value = |name: &str| env.iter().find(|(key, _)| *key == name).unwrap().1.unwrap();
        assert_eq!(value("PYTHONUTF8"), "1");
        assert_eq!(value("PYTHONPATH"), config.sdk_dir.as_os_str());
        assert_eq!(value("PRAIDE_RUN_ID"), "run-test");
        assert_eq!(value("PRAIDE_API_VERSION"), "1");
    }
    use crate::services::{
        project::ProjectState,
        service_error::{NoopSink, RecordingSink, ServiceErrorCode},
        task_service::NewSubTask,
    };
    use crate::types::task::{SubTask, TaskStatus};
    use std::{io::Cursor, sync::atomic::AtomicI32};
    use tempfile::tempdir;

    struct FakeState {
        exit_code: AtomicI32,
        fail_spawn: AtomicBool,
        fail_locate: AtomicBool,
        script: Mutex<Option<PathBuf>>,
    }

    struct FakeChild(Arc<FakeState>);

    impl ChildProcess for FakeChild {
        fn take_stdin(&mut self) -> Option<Box<dyn Write + Send>> {
            Some(Box::new(io::sink()))
        }
        fn take_stdout(&mut self) -> Option<Box<dyn Read + Send>> {
            Some(Box::new(Cursor::new(Vec::<u8>::new())))
        }
        fn take_stderr(&mut self) -> Option<Box<dyn Read + Send>> {
            Some(Box::new(Cursor::new(Vec::<u8>::new())))
        }
        fn try_wait(&mut self) -> io::Result<Option<i32>> {
            let code = self.0.exit_code.load(Ordering::SeqCst);
            Ok((code >= 0).then_some(code))
        }
        fn kill(&mut self) -> io::Result<()> {
            self.0.exit_code.store(137, Ordering::SeqCst);
            Ok(())
        }
    }

    struct FakeLauncher {
        state: Arc<FakeState>,
    }

    impl ChildLauncher for FakeLauncher {
        fn locate(&self) -> io::Result<()> {
            if self.state.fail_locate.load(Ordering::SeqCst) {
                return Err(io::Error::new(io::ErrorKind::NotFound, "uv missing"));
            }
            Ok(())
        }

        fn spawn(&self, config: &LaunchConfig) -> io::Result<Box<dyn ChildProcess>> {
            let patches_directory = config
                .root
                .join(".praide")
                .join("runs")
                .join(&config.run_id)
                .join("patches");
            let mut running = Vec::new();
            for entry in fs::read_dir(patches_directory)? {
                let entry = entry?;
                let path = entry.path();
                if path
                    .extension()
                    .is_some_and(|extension| extension == "json")
                    && path
                        .file_stem()
                        .and_then(|stem| stem.to_str())
                        .is_some_and(|stem| stem.bytes().all(|byte| byte.is_ascii_digit()))
                {
                    let patch = fs::read(path).and_then(|bytes| {
                        serde_json::from_slice::<files::Patch>(&bytes)
                            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
                    })?;
                    if patch.status == files::PatchStatus::Running {
                        running.push(patch);
                    }
                }
            }
            if running.len() != 1 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "spawn did not have exactly one running patch",
                ));
            }
            if self.state.fail_spawn.load(Ordering::SeqCst) {
                return Err(io::Error::new(io::ErrorKind::NotFound, "uv missing"));
            }
            *self.state.script.lock().unwrap() = Some(config.script.clone());
            Ok(Box::new(FakeChild(self.state.clone())))
        }
    }

    struct Harness {
        _root: tempfile::TempDir,
        _data: tempfile::TempDir,
        project: Arc<ProjectState>,
        task_id: String,
        manager: RunManager,
        fake: Arc<FakeState>,
        sink: RecordingSink,
    }

    fn harness(timeout: Duration, fail_spawn: bool) -> Harness {
        harness_with_grace(timeout, DEFAULT_FINISH_GRACE, fail_spawn)
    }

    #[test]
    fn standalone_run_owns_patch_without_mutating_a_task() {
        let h = harness(Duration::from_secs(30), false);
        let project = h.project.services().unwrap();
        let tasks = &project.tasks;
        let before = tasks.get(&h.task_id).unwrap();
        h.sink.take();
        let run = h
            .manager
            .run_start_standalone(
                &h.project,
                "Fix the parser".into(),
                Arc::new(Registry::default()),
                Arc::new(h.sink.clone()),
            )
            .unwrap();
        assert_eq!(run.task_id, None);
        let patches = files::patch_records(&project, &run.run_id).unwrap();
        assert_eq!(patches.len(), 1);
        assert_eq!(patches[0].1.task_id, None);
        let input = patches[0].1.input.as_ref().unwrap();
        assert_eq!(input.kind, files::PatchInputKind::Message);
        assert_eq!(input.text, "Fix the parser");
        assert_eq!(tasks.get(&h.task_id).unwrap().rev, before.rev);
        assert!(h
            .sink
            .take()
            .iter()
            .any(|event| matches!(event, ChangeEvent::RunStarted { task_id: None, .. })));
        h.fake.exit_code.store(0, Ordering::SeqCst);
        let finished = wait_outcome(&h.manager);
        wait_inactive(&h.manager);
        assert_eq!(finished.outcome, Some(RunOutcome::NeedsReview));
        assert_eq!(tasks.get(&h.task_id).unwrap().rev, before.rev);
        h.manager
            .run_delete(&h.project, &run.run_id, Arc::new(NoopSink))
            .unwrap();
        assert_eq!(tasks.get(&h.task_id).unwrap().rev, before.rev);
    }

    #[test]
    fn standalone_run_rejects_empty_message_and_spawn_failure_leaves_tasks_untouched() {
        let h = harness(Duration::from_secs(30), true);
        let before = h.project.services().unwrap().tasks.get(&h.task_id).unwrap();
        let start = |message: &str| {
            h.manager.run_start_standalone(
                &h.project,
                message.into(),
                Arc::new(Registry::default()),
                Arc::new(h.sink.clone()),
            )
        };
        assert_eq!(start("  ").unwrap_err().code, ServiceErrorCode::Validation);
        assert_eq!(
            start("Hello").unwrap_err().code,
            ServiceErrorCode::RuntimeUnavailable
        );
        let after = h.project.services().unwrap().tasks.get(&h.task_id).unwrap();
        assert_eq!(after.rev, before.rev);
        assert_eq!(after.status, before.status);
    }

    fn harness_with_grace(timeout: Duration, finish_grace: Duration, fail_spawn: bool) -> Harness {
        harness_with_run_history(timeout, finish_grace, fail_spawn, None)
    }

    fn harness_with_run_history(
        timeout: Duration,
        finish_grace: Duration,
        fail_spawn: bool,
        runs: Option<Vec<String>>,
    ) -> Harness {
        let root = tempdir().unwrap();
        let data = tempdir().unwrap();
        let workflow_dir = root.path().join(".praide/workflows");
        fs::create_dir_all(&workflow_dir).unwrap();
        fs::write(workflow_dir.join(workflows::ENTRY_FILE), "pass").unwrap();
        let workflow =
            workflows::resolve_active_with_dirs(root.path(), Some(data.path()), None, None)
                .unwrap();
        workflows::trust(root.path(), &workflow.script_hash, Some(data.path())).unwrap();
        let sink = RecordingSink::default();
        let project = Arc::new(ProjectState::default());
        project.open(root.path(), sink.clone()).unwrap();
        let mut task = crate::types::task::TaskItem::new("task");
        task.runs = runs;
        let task = project.services().unwrap().tasks.create(task).unwrap();
        let fake = Arc::new(FakeState {
            exit_code: AtomicI32::new(-1),
            fail_spawn: AtomicBool::new(fail_spawn),
            fail_locate: AtomicBool::new(false),
            script: Mutex::new(None),
        });
        let manager = RunManager::with_options_and_grace(
            Arc::new(FakeLauncher {
                state: fake.clone(),
            }),
            timeout,
            finish_grace,
            Some(data.path().to_path_buf()),
            PathBuf::from(env!("CARGO_MANIFEST_DIR")),
            None,
        );
        Harness {
            _root: root,
            _data: data,
            project,
            task_id: task.id,
            manager,
            fake,
            sink,
        }
    }

    fn no_entry_harness() -> Harness {
        let root = tempdir().unwrap();
        let data = tempdir().unwrap();
        let workflow_dir = root.path().join(".praide/workflows");
        fs::create_dir_all(&workflow_dir).unwrap();
        fs::write(workflow_dir.join("helper.py"), "pass").unwrap();
        let sink = RecordingSink::default();
        let project = Arc::new(ProjectState::default());
        project.open(root.path(), sink.clone()).unwrap();
        let task = project
            .services()
            .unwrap()
            .tasks
            .create(crate::types::task::TaskItem::new("task"))
            .unwrap();
        let fake = Arc::new(FakeState {
            exit_code: AtomicI32::new(-1),
            fail_spawn: AtomicBool::new(false),
            fail_locate: AtomicBool::new(false),
            script: Mutex::new(None),
        });
        let manager = RunManager::with_options(
            Arc::new(FakeLauncher {
                state: fake.clone(),
            }),
            Duration::from_secs(30),
            Some(data.path().to_path_buf()),
            PathBuf::from(env!("CARGO_MANIFEST_DIR")),
            None,
        );
        Harness {
            _root: root,
            _data: data,
            project,
            task_id: task.id,
            manager,
            fake,
            sink,
        }
    }

    fn patch_list_fixture() -> (tempfile::TempDir, Arc<ProjectState>, RunManager) {
        let root = tempdir().unwrap();
        let project = Arc::new(ProjectState::default());
        project.open(root.path(), NoopSink).unwrap();
        (root, project, RunManager::default())
    }

    fn add_patch_list_task(project: &ProjectState, id: &str) {
        let mut task = crate::types::task::TaskItem::new(id);
        task.id = id.to_owned();
        project.services().unwrap().tasks.create(task).unwrap();
    }

    fn add_patch_list_run(root: &Path, run_id: &str, task_id: &str, started_at: u64) -> PathBuf {
        let record = RunRecord {
            run_id: run_id.into(),
            task_id: Some(task_id.into()),
            workflow: "default".into(),
            source: workflows::WorkflowSource::Project,
            script_hash: "hash".into(),
            started_at,
            ended_at: Some(started_at),
            outcome: Some(RunOutcome::NeedsReview),
            reason: None,
            summary: None,
            steps: Vec::new(),
            task_snapshot: Default::default(),
            conversation_summary: None,
        };
        let directory = root.join(".praide/runs").join(run_id);
        write_run_record(&directory, &record).unwrap();
        fs::create_dir_all(directory.join("patches")).unwrap();
        directory
    }

    fn write_patch_list_record(
        directory: &Path,
        id: &str,
        run_id: &str,
        task_id: &str,
        created_at: u64,
    ) {
        fs::write(
            directory.join("patches").join(format!("{created_at}.json")),
            serde_json::json!({
                "id": id, "runId": run_id, "taskId": task_id, "title": id,
                "status": "pending", "createdAt": created_at, "files": []
            })
            .to_string(),
        )
        .unwrap();
    }

    #[test]
    fn patch_list_task_id_unions_runs_newest_first_and_excludes_other_tasks() {
        let (root, project, manager) = patch_list_fixture();
        add_patch_list_task(&project, "task-a");
        add_patch_list_task(&project, "task-b");
        let first = add_patch_list_run(root.path(), "run-a", "task-a", 1);
        let second = add_patch_list_run(root.path(), "run-b", "task-a", 2);
        let other = add_patch_list_run(root.path(), "run-c", "task-b", 3);
        write_patch_list_record(&first, "p-1", "run-a", "task-a", 10);
        write_patch_list_record(&second, "p-2", "run-b", "task-a", 20);
        write_patch_list_record(&other, "p-3", "run-c", "task-b", 30);
        let patches = manager.patch_list(&project, None, Some("task-a")).unwrap();
        assert_eq!(
            patches
                .iter()
                .map(|patch| patch.id.as_str())
                .collect::<Vec<_>>(),
            ["p-2", "p-1"]
        );
    }

    #[test]
    fn patch_list_task_id_unknown_task_is_empty() {
        let (_root, project, manager) = patch_list_fixture();
        assert!(manager
            .patch_list(&project, None, Some("unknown-task"))
            .unwrap()
            .is_empty());
    }

    #[test]
    fn patch_list_task_id_and_run_id_returns_validation() {
        let (_root, project, manager) = patch_list_fixture();
        let error = manager
            .patch_list(&project, Some("run-a"), Some("task-a"))
            .unwrap_err();
        assert_eq!(error.code, ServiceErrorCode::Validation);
        assert_eq!(error.message, "give either runId or taskId");
    }

    #[test]
    fn patch_list_run_id_and_no_arguments_preserve_existing_fallback_behavior() {
        let (root, project, manager) = patch_list_fixture();
        add_patch_list_task(&project, "task-a");
        let run = add_patch_list_run(root.path(), "run-a", "task-a", 1);
        write_patch_list_record(&run, "p-1", "run-a", "task-a", 10);
        assert_eq!(
            manager
                .patch_list(&project, Some("run-a"), None)
                .unwrap()
                .len(),
            1
        );
        assert!(manager.patch_list(&project, None, None).unwrap().is_empty());
    }

    #[test]
    fn patch_list_skips_corrupt_patch_for_task_id_and_run_id() {
        let (root, project, manager) = patch_list_fixture();
        add_patch_list_task(&project, "task-a");
        let run = add_patch_list_run(root.path(), "run-a", "task-a", 1);
        write_patch_list_record(&run, "p-1", "run-a", "task-a", 10);
        fs::write(run.join("patches/2.json"), "{").unwrap();
        for (run_id, task_id) in [(Some("run-a"), None), (None, Some("task-a"))] {
            let patches = manager.patch_list(&project, run_id, task_id).unwrap();
            assert_eq!(
                patches
                    .iter()
                    .map(|patch| patch.id.as_str())
                    .collect::<Vec<_>>(),
                ["p-1"]
            );
        }
    }

    #[test]
    fn patch_list_task_id_skips_run_with_unreadable_record() {
        let (root, project, manager) = patch_list_fixture();
        add_patch_list_task(&project, "task-a");
        let valid = add_patch_list_run(root.path(), "run-valid", "task-a", 1);
        write_patch_list_record(&valid, "p-1", "run-valid", "task-a", 10);
        let corrupt = root.path().join(".praide/runs/run-corrupt");
        fs::create_dir_all(corrupt.join("run.json")).unwrap();
        assert_eq!(
            manager
                .patch_list(&project, None, Some("task-a"))
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn patch_list_task_id_marks_only_journaled_patches() {
        let (root, project, manager) = patch_list_fixture();
        add_patch_list_task(&project, "task-a");
        let run = add_patch_list_run(root.path(), "run-a", "task-a", 1);
        write_patch_list_record(&run, "p-1", "run-a", "task-a", 10);
        write_patch_list_record(&run, "p-2", "run-a", "task-a", 9);
        fs::write(run.join("patches/p-1.journal.json"), "{}").unwrap();
        let patches = manager.patch_list(&project, None, Some("task-a")).unwrap();
        assert!(
            patches
                .iter()
                .find(|patch| patch.id == "p-1")
                .unwrap()
                .journaled
        );
        assert!(
            !patches
                .iter()
                .find(|patch| patch.id == "p-2")
                .unwrap()
                .journaled
        );
    }

    #[test]
    fn run_list_sorts_limits_and_skips_corrupt_records() {
        let root = tempdir().unwrap();
        let project = ProjectState::default();
        project.open(root.path(), NoopSink).unwrap();
        let manager = RunManager::default();
        let runs_directory = root.path().join(".praide/runs");

        for record in [
            RunRecord {
                run_id: "older".into(),
                task_id: Some("task-1".into()),
                workflow: "default".into(),
                source: workflows::WorkflowSource::Project,
                script_hash: "hash".into(),
                started_at: 10,
                ended_at: Some(11),
                outcome: Some(RunOutcome::NeedsReview),
                reason: None,
                summary: None,
                steps: Vec::new(),
                task_snapshot: Default::default(),
                conversation_summary: None,
            },
            RunRecord {
                run_id: "active".into(),
                task_id: Some("task-2".into()),
                workflow: "default".into(),
                source: workflows::WorkflowSource::Global,
                script_hash: "global-hash".into(),
                started_at: 30,
                ended_at: None,
                outcome: None,
                reason: None,
                summary: None,
                steps: Vec::new(),
                task_snapshot: Default::default(),
                conversation_summary: None,
            },
            RunRecord {
                run_id: "middle".into(),
                task_id: Some("task-3".into()),
                workflow: "other".into(),
                source: workflows::WorkflowSource::Project,
                script_hash: "hash".into(),
                started_at: 20,
                ended_at: Some(21),
                outcome: Some(RunOutcome::Failed),
                reason: Some("failure".into()),
                summary: Some("summary".into()),
                steps: Vec::new(),
                task_snapshot: Default::default(),
                conversation_summary: None,
            },
        ] {
            write_run_record(&runs_directory.join(&record.run_id), &record).unwrap();
        }
        let corrupt_directory = runs_directory.join("corrupt");
        fs::create_dir_all(&corrupt_directory).unwrap();
        fs::write(corrupt_directory.join("run.json"), "{").unwrap();

        let records = manager.run_list(&project, 50).unwrap();
        assert_eq!(
            records
                .iter()
                .map(|record| record.run_id.as_str())
                .collect::<Vec<_>>(),
            ["active", "middle", "older"]
        );
        assert_eq!(
            manager
                .run_list(&project, 2)
                .unwrap()
                .iter()
                .map(|record| record.run_id.as_str())
                .collect::<Vec<_>>(),
            ["active", "middle"]
        );
        assert_eq!(
            serde_json::to_value(&records[0]).unwrap(),
            serde_json::json!({
                "runId": "active",
                "taskId": "task-2",
                "workflow": "default",
                "source": "global",
                "scriptHash": "global-hash",
                "startedAt": 30,
                "steps": [],
                "taskSnapshot": {
                    "taskId": "",
                    "rev": 0,
                    "title": "",
                    "anchors": [],
                    "linkedNoteIds": [],
                    "subTasks": []
                }
            })
        );
    }

    #[test]
    fn run_start_requires_a_choice_for_no_entry_and_refuses_reserved_entries() {
        let h = harness(Duration::from_secs(3), false);
        let directory = h._root.path().join(".praide/workflows");
        fs::remove_file(directory.join(workflows::ENTRY_FILE)).unwrap();
        fs::write(directory.join("Main.py"), "pass").unwrap();
        let error = start(&h).unwrap_err();
        assert_eq!(error.code, ServiceErrorCode::WorkflowChoiceRequired);
        assert_eq!(
            error.message,
            "This project's workflows folder has no main.py. Choose which workflow to use."
        );

        fs::remove_file(directory.join("Main.py")).unwrap();
        fs::write(directory.join("Praide.py"), "pass").unwrap();
        let error = start(&h).unwrap_err();
        assert_eq!(error.code, ServiceErrorCode::Validation);
        assert_eq!(
            error.message,
            "Praide.py would shadow the Praide SDK; rename it"
        );
        assert_eq!(
            h.project
                .services()
                .unwrap()
                .tasks
                .get(&h.task_id)
                .unwrap()
                .status,
            crate::types::task::TaskStatus::Ready
        );
    }

    #[test]
    fn run_log_reads_tail_validates_ids_and_clamps_limits() {
        let root = tempdir().unwrap();
        let project = ProjectState::default();
        project.open(root.path(), NoopSink).unwrap();
        let manager = RunManager::default();
        let log_directory = root.path().join(".praide/runs/run-1");
        fs::create_dir_all(&log_directory).unwrap();
        let contents = (0..10_000)
            .map(|line| format!("line-{line}\n"))
            .collect::<String>();
        fs::write(log_directory.join("run.log"), contents).unwrap();

        assert_eq!(
            manager.run_log(&project, "run-1", 3).unwrap(),
            ["line-9997", "line-9998", "line-9999"]
        );
        assert_eq!(
            serde_json::to_value(manager.run_log(&project, "run-1", 2).unwrap()).unwrap(),
            serde_json::json!(["line-9998", "line-9999"])
        );
        assert_eq!(
            manager.run_log(&project, "run-1", 0).unwrap(),
            ["line-9999"]
        );
        let clamped = manager.run_log(&project, "run-1", 10_000).unwrap();
        assert_eq!(clamped.len(), 2000);
        assert_eq!(clamped.first().map(String::as_str), Some("line-8000"));
        assert_eq!(clamped.last().map(String::as_str), Some("line-9999"));

        fs::write(log_directory.join("empty.log"), "").unwrap();
        assert!(read_log_tail(&log_directory.join("empty.log"), 20)
            .unwrap()
            .is_empty());
        assert!(manager.run_log(&project, "missing", 20).unwrap().is_empty());

        let unopened_project = ProjectState::default();
        for invalid in [r"..\x".to_owned(), "../x".to_owned(), "x".repeat(65)] {
            assert_eq!(
                manager
                    .run_log(&unopened_project, &invalid, 10)
                    .unwrap_err()
                    .code,
                ServiceErrorCode::Validation
            );
        }
    }

    #[test]
    fn reused_run_log_gets_fresh_process_allowance_and_one_spawn_line_per_spawn() {
        let directory = tempdir().unwrap();
        let log_path = directory.path().join("run.log");
        fs::write(&log_path, vec![b'x'; MAX_LOG_BYTES as usize]).unwrap();
        append_spawn_log_line(&log_path, 100, 1);
        let second_spawn_bytes = append_spawn_log_line(&log_path, 100, 2);
        let output = b"second process output\n";
        let expected_len = fs::metadata(&log_path).unwrap().len() + output.len() as u64;
        spawn_log_reader(
            Box::new(Cursor::new(output)),
            log_path.clone(),
            "run-1".into(),
            Arc::new(NoopSink),
            second_spawn_bytes,
        );

        let deadline = Instant::now() + Duration::from_secs(2);
        while fs::metadata(&log_path).unwrap().len() < expected_len && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        let log = fs::read_to_string(&log_path).unwrap();
        assert!(log.ends_with("spawn patch 100 attempt 2\nsecond process output\n"));
        assert_eq!(log.matches("spawn patch 100 attempt 1\n").count(), 1);
        assert_eq!(log.matches("spawn patch 100 attempt 2\n").count(), 1);
    }

    #[test]
    fn run_get_by_id_reads_finished_records_and_reports_invalid_or_missing_ids() {
        let root = tempdir().unwrap();
        let project = ProjectState::default();
        project.open(root.path(), NoopSink).unwrap();
        let manager = RunManager::default();
        let finished = RunRecord {
            run_id: "finished-run".into(),
            task_id: Some("task-1".into()),
            workflow: "default".into(),
            source: workflows::WorkflowSource::Project,
            script_hash: "hash".into(),
            started_at: 10,
            ended_at: Some(11),
            outcome: Some(RunOutcome::NeedsReview),
            reason: None,
            summary: None,
            steps: Vec::new(),
            task_snapshot: Default::default(),
            conversation_summary: None,
        };
        write_run_record(
            &root
                .path()
                .join(".praide")
                .join("runs")
                .join(&finished.run_id),
            &finished,
        )
        .unwrap();

        assert_eq!(
            manager
                .run_get_by_id(&project, &finished.run_id)
                .unwrap()
                .run_id,
            finished.run_id
        );
        assert_eq!(
            manager
                .run_get_by_id(&project, "../invalid")
                .unwrap_err()
                .code,
            ServiceErrorCode::Validation
        );
        assert_eq!(
            manager
                .run_get_by_id(&project, "missing-run")
                .unwrap_err()
                .code,
            ServiceErrorCode::NotFound
        );
    }

    #[test]
    fn run_delete_removes_artifacts_task_reference_and_emits_event() {
        let root = tempdir().unwrap();
        let sink = RecordingSink::default();
        let project = ProjectState::default();
        project.open(root.path(), sink.clone()).unwrap();
        let services = project.services().unwrap();
        let mut task = crate::types::task::TaskItem::new("task");
        task.runs = Some(vec!["finished-run".into(), "other-run".into()]);
        let task = services.tasks.create(task).unwrap();
        let manager = RunManager::default();
        let record = RunRecord {
            run_id: "finished-run".into(),
            task_id: Some(task.id.clone()),
            workflow: "default".into(),
            source: workflows::WorkflowSource::Project,
            script_hash: "hash".into(),
            started_at: 10,
            ended_at: Some(11),
            outcome: Some(RunOutcome::NeedsReview),
            reason: None,
            summary: None,
            steps: Vec::new(),
            task_snapshot: Default::default(),
            conversation_summary: None,
        };
        let run_directory = root
            .path()
            .join(".praide")
            .join("runs")
            .join(&record.run_id);
        write_run_record(&run_directory, &record).unwrap();
        let thinking_path = run_directory.join("patches/1.thinking.jsonl");
        fs::create_dir_all(thinking_path.parent().unwrap()).unwrap();
        fs::write(&thinking_path, "{\"text\":\"sidecar\"}\n").unwrap();

        manager
            .run_delete(&project, &record.run_id, Arc::new(sink.clone()))
            .unwrap();

        assert!(!run_directory.exists());
        assert!(!thinking_path.exists());
        assert_eq!(
            services.tasks.get(&task.id).unwrap().runs,
            Some(vec!["other-run".into()])
        );
        assert!(sink
            .events()
            .iter()
            .any(|event| matches!(event, ChangeEvent::RunDeleted(id) if id == "finished-run")));
        assert!(manager.run_get().unwrap().is_none());
    }

    #[test]
    fn legacy_run_json_without_steps_deserializes_with_empty_steps() {
        let legacy = serde_json::json!({
            "runId":"old-run",
            "taskId":"task-id",
            "workflow":"default",
            "source":"global",
            "scriptHash":"hash",
            "startedAt":1,
            "endedAt":2,
            "outcome":"needs_review"
        });
        let record: RunRecord = serde_json::from_value(legacy).unwrap();
        assert!(record.steps.is_empty());
    }

    fn start(harness: &Harness) -> Result<RunRecord, ServiceError> {
        let task = harness
            .project
            .services()
            .unwrap()
            .tasks
            .get(&harness.task_id)
            .unwrap();
        harness.manager.run_start(
            &harness.project,
            task.id,
            task.rev,
            Arc::new(harness.sink.clone()),
        )
    }

    fn start_with_feedback(
        harness: &Harness,
        feedback: Option<files::RunFeedback>,
    ) -> Result<RunRecord, ServiceError> {
        let task = harness
            .project
            .services()
            .unwrap()
            .tasks
            .get(&harness.task_id)
            .unwrap();
        harness.manager.run_start_with_feedback(
            &harness.project,
            task.id,
            task.rev,
            feedback,
            Arc::new(Registry::default()),
            Arc::new(harness.sink.clone()),
        )
    }

    fn ready_task(harness: &Harness) {
        let tasks = &harness.project.services().unwrap().tasks;
        let task = tasks.get(&harness.task_id).unwrap();
        if task.status != TaskStatus::Ready {
            tasks
                .set_status(&task.id, TaskStatus::Ready, task.rev, Actor::Ui)
                .unwrap();
        }
    }

    fn finish_active(harness: &Harness, exit_code: i32) -> RunRecord {
        harness.fake.exit_code.store(exit_code, Ordering::SeqCst);
        wait_inactive(&harness.manager);
        wait_outcome(&harness.manager)
    }

    fn patch_for(harness: &Harness, run: &RunRecord) -> files::Patch {
        let project = harness.project.services().unwrap();
        let (_, patch) = files::patch_records(&project, &run.run_id)
            .unwrap()
            .into_iter()
            .last()
            .expect("run should have a patch");
        patch
    }

    fn remove_patch_input(harness: &Harness, run: &RunRecord, index: usize) {
        let patch_path = harness
            ._root
            .path()
            .join(".praide/runs")
            .join(&run.run_id)
            .join(format!("patches/{index}.json"));
        let mut patch: serde_json::Value =
            serde_json::from_slice(&fs::read(&patch_path).unwrap()).unwrap();
        patch.as_object_mut().unwrap().remove("input");
        fs::write(&patch_path, serde_json::to_vec(&patch).unwrap()).unwrap();
    }

    #[test]
    fn run_start_appends_feedback_or_changed_task_and_rejects_unchanged_input() {
        let harness = harness(Duration::from_secs(3), false);
        let first = start(&harness).unwrap();
        let first_patch = patch_for(&harness, &first);
        assert_eq!(
            files::patch_records(&harness.project.services().unwrap(), &first.run_id).unwrap()[0].0,
            1
        );
        assert_eq!(first_patch.status, files::PatchStatus::Running);
        assert_eq!(
            first_patch.input.as_ref().unwrap().kind,
            files::PatchInputKind::Task
        );
        assert!(harness.sink.events().iter().any(|event| matches!(
            event,
            ChangeEvent::PatchCreated(summary) if summary.id == first_patch.id
        )));
        finish_active(&harness, 0);

        ready_task(&harness);
        let unchanged_error = start(&harness).unwrap_err();
        assert_eq!(unchanged_error.code, ServiceErrorCode::Validation);
        assert!(unchanged_error
            .message
            .contains("nothing changed since the last response"));
        assert_eq!(
            files::patch_records(&harness.project.services().unwrap(), &first.run_id)
                .unwrap()
                .len(),
            1
        );
        assert!(harness.manager.lock_state().unwrap().active.is_none());
        assert_eq!(
            harness
                .sink
                .events()
                .iter()
                .filter(|event| matches!(event, ChangeEvent::RunStarted { .. }))
                .count(),
            1
        );

        remove_patch_input(&harness, &first, 1);
        fs::write(harness._root.path().join("reference.txt"), "reference").unwrap();
        harness.fake.exit_code.store(-1, Ordering::SeqCst);
        let continued = start_with_feedback(
            &harness,
            Some(files::RunFeedback {
                text: Some("Please change the heading verbatim.".into()),
                attachments: Some(vec![files::PatchAttachment {
                    path: "reference.txt".into(),
                }]),
            }),
        )
        .unwrap();
        assert_eq!(continued.run_id, first.run_id);
        let feedback_patch = patch_for(&harness, &continued);
        assert_ne!(feedback_patch.id, first_patch.id);
        let feedback_input = feedback_patch.input.as_ref().unwrap();
        assert_eq!(feedback_input.kind, files::PatchInputKind::Feedback);
        assert_eq!(feedback_input.text, "Please change the heading verbatim.");
        assert_eq!(feedback_input.attachments[0].path, "reference.txt");
        finish_active(&harness, 0);

        ready_task(&harness);
        let services = harness.project.services().unwrap();
        let task = services.tasks.get(&harness.task_id).unwrap();
        let changed = services
            .tasks
            .set_acceptance_criteria(&task.id, Some("new criterion".into()), task.rev)
            .unwrap();
        harness.fake.exit_code.store(-1, Ordering::SeqCst);
        let task_run = start(&harness).unwrap();
        let task_patch = patch_for(&harness, &task_run);
        let task_input = task_patch.input.as_ref().unwrap();
        assert_eq!(task_input.kind, files::PatchInputKind::Task);
        assert!(task_input.text.is_empty());
        assert_eq!(
            task_input.task_rev,
            services.tasks.get(&harness.task_id).unwrap().rev
        );
        assert_eq!(task_input.task_hash, task_hash(&changed).unwrap());
        assert_eq!(task_run.run_id, first.run_id);
        assert_eq!(
            services.tasks.get(&harness.task_id).unwrap().runs,
            Some(vec![first.run_id.clone()])
        );
        finish_active(&harness, 0);

        let run_log = fs::read_to_string(
            harness
                ._root
                .path()
                .join(".praide/runs")
                .join(&first.run_id)
                .join("run.log"),
        )
        .unwrap();
        for line in [
            "spawn patch 1 attempt 1",
            "spawn patch 2 attempt 1",
            "spawn patch 3 attempt 1",
        ] {
            assert_eq!(run_log.matches(line).count(), 1);
        }
    }

    #[test]
    fn failed_feedback_patch_retry_preserves_feedback_and_attachments() {
        let harness = harness(Duration::from_secs(3), false);
        fs::write(harness._root.path().join("reference.txt"), "reference").unwrap();

        let first = start(&harness).unwrap();
        finish_active(&harness, 1);
        ready_task(&harness);
        harness.fake.exit_code.store(-1, Ordering::SeqCst);
        let appended = start_with_feedback(
            &harness,
            Some(files::RunFeedback {
                text: Some("Keep this exact feedback.".into()),
                attachments: Some(vec![files::PatchAttachment {
                    path: "reference.txt".into(),
                }]),
            }),
        )
        .unwrap();
        assert_eq!(appended.run_id, first.run_id);
        let failed_feedback = patch_for(&harness, &appended);
        assert_eq!(
            failed_feedback.input.as_ref().unwrap().kind,
            files::PatchInputKind::Feedback
        );
        finish_active(&harness, 1);

        ready_task(&harness);
        let services = harness.project.services().unwrap();
        let task = services.tasks.get(&harness.task_id).unwrap();
        let changed_task = services
            .tasks
            .set_acceptance_criteria(
                &task.id,
                Some("changed before feedback retry".into()),
                task.rev,
            )
            .unwrap();
        harness.fake.exit_code.store(-1, Ordering::SeqCst);
        let retry = start(&harness).unwrap();
        let reopened = patch_for(&harness, &retry);
        assert_eq!(reopened.id, failed_feedback.id);
        assert_eq!(reopened.attempt, 2);
        let input = reopened.input.as_ref().unwrap();
        assert_eq!(input.kind, files::PatchInputKind::Feedback);
        assert_eq!(input.text, "Keep this exact feedback.");
        assert_eq!(input.attachments[0].path, "reference.txt");
        assert_eq!(input.task_hash, task_hash(&changed_task).unwrap());
        finish_active(&harness, 0);
    }

    #[test]
    fn run_start_creates_a_new_run_when_latest_legacy_run_has_no_patches() {
        let harness = harness_with_run_history(
            Duration::from_secs(3),
            DEFAULT_FINISH_GRACE,
            false,
            Some(vec!["legacy-run".into()]),
        );
        let legacy = RunRecord {
            run_id: "legacy-run".into(),
            task_id: Some(harness.task_id.clone()),
            workflow: "default".into(),
            source: workflows::WorkflowSource::Project,
            script_hash: "legacy".into(),
            started_at: 1,
            ended_at: Some(2),
            outcome: Some(RunOutcome::NeedsReview),
            reason: None,
            summary: None,
            steps: Vec::new(),
            task_snapshot: Default::default(),
            conversation_summary: None,
        };
        write_run_record(
            &harness
                ._root
                .path()
                .join(".praide/runs")
                .join(&legacy.run_id),
            &legacy,
        )
        .unwrap();

        let started = start(&harness).unwrap();
        assert_ne!(started.run_id, legacy.run_id);
        assert_eq!(
            harness
                .project
                .services()
                .unwrap()
                .tasks
                .get(&harness.task_id)
                .unwrap()
                .runs,
            Some(vec![legacy.run_id, started.run_id.clone()])
        );
        let patches =
            files::patch_records(&harness.project.services().unwrap(), &started.run_id).unwrap();
        assert_eq!(patches.len(), 1);
        assert_eq!(patches[0].0, 1);
        assert_eq!(patches[0].1.status, files::PatchStatus::Running);
        finish_active(&harness, 0);
    }

    #[test]
    fn legacy_applied_patch_without_input_appends_a_task_patch() {
        let harness = harness(Duration::from_secs(3), false);
        let first = start(&harness).unwrap();
        finish_active(&harness, 0);
        remove_patch_input(&harness, &first, 1);
        ready_task(&harness);
        harness.fake.exit_code.store(-1, Ordering::SeqCst);

        let continued = start(&harness).unwrap();
        assert_eq!(continued.run_id, first.run_id);
        let appended = patch_for(&harness, &continued);
        let input = appended.input.as_ref().unwrap();
        assert_eq!(input.kind, files::PatchInputKind::Task);
        assert_eq!(
            input.task_hash,
            task_hash(
                &harness
                    .project
                    .services()
                    .unwrap()
                    .tasks
                    .get(&harness.task_id)
                    .unwrap()
            )
            .unwrap()
        );
        finish_active(&harness, 0);
    }

    #[test]
    fn run_start_requires_an_existing_run_for_feedback_and_rejects_running_or_pending_patches() {
        let harness = harness(Duration::from_secs(3), false);
        let no_run_feedback = start_with_feedback(
            &harness,
            Some(files::RunFeedback {
                text: Some("feedback".into()),
                attachments: None,
            }),
        )
        .unwrap_err();
        assert_eq!(no_run_feedback.code, ServiceErrorCode::Validation);
        assert!(harness.manager.lock_state().unwrap().active.is_none());
        assert!(harness
            .project
            .services()
            .unwrap()
            .tasks
            .get(&harness.task_id)
            .unwrap()
            .runs
            .is_none());

        let run = start(&harness).unwrap();
        remove_patch_input(&harness, &run, 1);
        let active_error = start(&harness).unwrap_err();
        assert_eq!(active_error.code, ServiceErrorCode::RunActive);
        let project = harness.project.services().unwrap();
        files::propose_patch(
            &project,
            &run.run_id,
            &harness.task_id,
            &harness._root.path().join(".praide/runs").join(&run.run_id),
            vec![files::PatchEdit::Write {
                path: "pending.txt".into(),
                content: "proposed".into(),
            }],
            "pending",
            None,
            &harness.sink,
        )
        .unwrap();
        let pending = finish_active(&harness, 0);
        assert_eq!(
            patch_for(&harness, &pending).status,
            files::PatchStatus::Pending
        );
        let pending_id = patch_for(&harness, &pending).id;
        ready_task(&harness);
        let pending_error = start(&harness).unwrap_err();
        assert_eq!(pending_error.code, ServiceErrorCode::PatchConflict);
        assert!(pending_error.message.contains(&pending_id));
    }

    #[test]
    fn discarded_patch_accepts_feedback_as_a_new_patch() {
        let harness = harness(Duration::from_secs(3), false);
        let run = start(&harness).unwrap();
        let project = harness.project.services().unwrap();
        let original = files::propose_patch(
            &project,
            &run.run_id,
            &harness.task_id,
            &harness._root.path().join(".praide/runs").join(&run.run_id),
            vec![files::PatchEdit::Write {
                path: "discarded.txt".into(),
                content: "proposed".into(),
            }],
            "discard",
            None,
            &harness.sink,
        )
        .unwrap();
        finish_active(&harness, 0);
        files::patch_discard(&project, &run.run_id, &original.id, false, &harness.sink).unwrap();
        remove_patch_input(&harness, &run, 1);
        ready_task(&harness);
        harness.fake.exit_code.store(-1, Ordering::SeqCst);
        let continued = start_with_feedback(
            &harness,
            Some(files::RunFeedback {
                text: Some("new response after discard".into()),
                attachments: None,
            }),
        )
        .unwrap();
        let appended = patch_for(&harness, &continued);
        assert_ne!(appended.id, original.id);
        assert_eq!(
            appended.input.as_ref().unwrap().kind,
            files::PatchInputKind::Feedback
        );
        assert_eq!(
            files::patch_get(&project, &run.run_id, &original.id)
                .unwrap()
                .status,
            files::PatchStatus::Discarded
        );
        assert!(harness.sink.events().iter().any(|event| matches!(
            event,
            ChangeEvent::PatchCreated(summary) if summary.id == appended.id
        )));
        finish_active(&harness, 0);
    }

    #[test]
    fn failed_patch_without_journal_accepts_feedback_without_changing_failure() {
        let harness = harness(Duration::from_secs(3), false);
        let run = start(&harness).unwrap();
        finish_active(&harness, 1);
        let project = harness.project.services().unwrap();
        let failed = files::patch_records(&project, &run.run_id)
            .unwrap()
            .pop()
            .unwrap()
            .1;
        remove_patch_input(&harness, &run, 1);
        remove_patch_input(&harness, &run, 1);
        ready_task(&harness);
        harness.fake.exit_code.store(-1, Ordering::SeqCst);
        let continued = start_with_feedback(
            &harness,
            Some(files::RunFeedback {
                text: Some("try a different solution".into()),
                attachments: None,
            }),
        )
        .unwrap();
        let appended = patch_for(&harness, &continued);
        assert_ne!(appended.id, failed.id);
        assert_eq!(
            appended.input.as_ref().unwrap().kind,
            files::PatchInputKind::Feedback
        );
        let unchanged = files::patch_get(&project, &run.run_id, &failed.id).unwrap();
        assert_eq!(unchanged.status, files::PatchStatus::Failed);
        assert_eq!(unchanged.rev, failed.rev);
        assert_eq!(unchanged.result, failed.result);
        finish_active(&harness, 0);
    }

    #[test]
    fn failed_patch_without_journal_reopens_in_place_and_clears_retry_data() {
        let harness = harness(Duration::from_secs(3), false);
        let services = harness.project.services().unwrap();
        let task = services.tasks.get(&harness.task_id).unwrap();
        let task = services
            .tasks
            .add_subtask(&task.id, SubTask::new("durable step"), task.rev)
            .unwrap();
        let subtask = task.sub_tasks.as_ref().unwrap()[0].clone();
        let first_run = start(&harness).unwrap();
        let context = active_rpc_context(&harness, &first_run);
        assert!(rpc::dispatch(
            &context,
            rpc_request(1, "step.start", serde_json::json!({"subtaskId":subtask.id}),),
        )
        .get("error")
        .is_none());
        assert!(rpc::dispatch(
            &context,
            rpc_request(
                2,
                "step.finish",
                serde_json::json!({"subtaskId":subtask.id,"outcome":"needs_review"}),
            ),
        )
        .get("error")
        .is_none());
        let before = patch_for(&harness, &first_run);
        let failed_run = finish_active(&harness, 1);
        assert_eq!(failed_run.steps.len(), 1);
        let mut failed = files::patch_get(&services, &first_run.run_id, &before.id).unwrap();
        failed.input = None;
        failed.files.push(files::PatchFile {
            path: "stale.txt".into(),
            op: files::PatchOp::Create,
            base_sha256: None,
            before: None,
            after: "stale".into(),
        });
        failed.steps.push(files::PatchStep {
            subtask_id: "old-subtask".into(),
            started_at: 1,
            finished_at: Some(2),
            result: None,
            files: Vec::new(),
        });
        failed.proposed_edit_count = 3;
        let path = harness
            ._root
            .path()
            .join(".praide/runs")
            .join(&first_run.run_id)
            .join("patches/1.json");
        fs::write(&path, serde_json::to_vec_pretty(&failed).unwrap()).unwrap();
        remove_patch_input(&harness, &first_run, 1);
        let thinking_path = path.with_file_name("1.thinking.jsonl");
        fs::write(&thinking_path, "{\"text\":\"retry data\"}\n").unwrap();

        ready_task(&harness);
        let task = services.tasks.get(&harness.task_id).unwrap();
        let changed_task = services
            .tasks
            .set_acceptance_criteria(&task.id, Some("updated before retry".into()), task.rev)
            .unwrap();
        thread::sleep(Duration::from_millis(2));
        harness.fake.exit_code.store(-1, Ordering::SeqCst);
        let retry = start(&harness).unwrap();
        assert_eq!(retry.run_id, first_run.run_id);
        assert!(retry.started_at > first_run.started_at);
        assert!(retry.ended_at.is_none());
        assert!(retry.outcome.is_none());
        assert!(retry.reason.is_none());
        assert!(retry.summary.is_none());
        assert!(retry.steps.is_empty());
        let active_get = harness.manager.run_get().unwrap().unwrap();
        assert_eq!(active_get.run_id, retry.run_id);
        assert_eq!(active_get.started_at, retry.started_at);
        assert!(active_get.ended_at.is_none());
        assert!(active_get.outcome.is_none());
        assert!(active_get.reason.is_none());
        assert!(active_get.summary.is_none());
        let listed = harness.manager.run_list(&harness.project, 50).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].run_id, retry.run_id);
        assert_eq!(listed[0].started_at, retry.started_at);
        assert!(listed[0].ended_at.is_none());
        assert!(listed[0].outcome.is_none());
        assert!(listed[0].reason.is_none());
        assert!(listed[0].summary.is_none());

        let reopened = patch_for(&harness, &retry);
        assert_eq!(reopened.id, failed.id);
        assert_eq!(reopened.created_at, failed.created_at);
        assert_eq!(reopened.attempt, 2);
        assert!(reopened.rev > failed.rev);
        assert_eq!(reopened.status, files::PatchStatus::Running);
        assert!(reopened.files.is_empty());
        assert!(reopened.steps.is_empty());
        assert_eq!(reopened.proposed_edit_count, 0);
        assert!(!thinking_path.exists());
        assert_eq!(
            reopened.input.as_ref().unwrap().task_hash,
            task_hash(&changed_task).unwrap()
        );
        let events = harness.sink.events();
        assert!(events.iter().any(|event| matches!(
            event,
            ChangeEvent::PatchUpdated(summary) if summary.id == reopened.id && summary.rev == reopened.rev
        )));
        finish_active(&harness, 0);
    }

    #[test]
    fn failed_patch_with_journal_resumes_and_feedback_is_blocked() {
        let harness = harness(Duration::from_secs(3), false);
        let services = harness.project.services().unwrap();
        let task = services.tasks.get(&harness.task_id).unwrap();
        let task = services
            .tasks
            .add_subtask(&task.id, SubTask::new("journal step"), task.rev)
            .unwrap();
        let subtask = task.sub_tasks.as_ref().unwrap()[0].clone();
        let first_run = start(&harness).unwrap();
        let context = active_rpc_context(&harness, &first_run);
        for (request_id, method, params) in [
            (1, "step.start", serde_json::json!({"subtaskId":subtask.id})),
            (
                2,
                "step.finish",
                serde_json::json!({"subtaskId":subtask.id,"outcome":"needs_review"}),
            ),
        ] {
            assert!(
                rpc::dispatch(&context, rpc_request(request_id, method, params))
                    .get("error")
                    .is_none()
            );
        }
        let first_patch = files::propose_patch(
            &services,
            &first_run.run_id,
            &harness.task_id,
            &harness
                ._root
                .path()
                .join(".praide/runs")
                .join(&first_run.run_id),
            vec![files::PatchEdit::Write {
                path: "journaled.txt".into(),
                content: "initial".into(),
            }],
            "journaled",
            None,
            &harness.sink,
        )
        .unwrap();
        files::append_patch_thinking(&services, &first_run.run_id, "before resume").unwrap();
        finish_active(&harness, 1);
        remove_patch_input(&harness, &first_run, 1);
        ready_task(&harness);

        let feedback_error = start_with_feedback(
            &harness,
            Some(files::RunFeedback {
                text: Some("different response".into()),
                attachments: None,
            }),
        )
        .unwrap_err();
        assert_eq!(feedback_error.code, ServiceErrorCode::PatchConflict);
        assert!(feedback_error.message.contains(&first_patch.id));

        harness.fake.exit_code.store(-1, Ordering::SeqCst);
        let resumed = start(&harness).unwrap();
        assert!(resumed.steps.is_empty());
        let reopened = patch_for(&harness, &resumed);
        assert_eq!(reopened.id, first_patch.id);
        assert_eq!(reopened.attempt, 2);
        assert_eq!(reopened.status, files::PatchStatus::Running);
        assert_eq!(reopened.files[0].after, "initial");
        assert_eq!(reopened.steps.len(), 1);
        assert_eq!(
            fs::read_to_string(harness._root.path().join("journaled.txt")).unwrap(),
            "initial"
        );
        assert!(files::patch_has_journal(&services, &resumed.run_id, &reopened.id).unwrap());
        files::append_patch_thinking(&services, &resumed.run_id, "after resume").unwrap();
        let thinking_path = harness
            ._root
            .path()
            .join(".praide/runs")
            .join(&resumed.run_id)
            .join("patches/1.thinking.jsonl");
        let thinking = fs::read_to_string(thinking_path).unwrap();
        assert_eq!(thinking.matches("\"text\":").count(), 2);
        assert!(thinking.contains("before resume"));
        assert!(thinking.contains("after resume"));
        assert_eq!(reopened.proposed_edit_count, 1);
        assert_eq!(
            reopened.input.as_ref().unwrap().task_hash,
            task_hash(&services.tasks.get(&harness.task_id).unwrap()).unwrap()
        );

        let later = files::propose_patch(
            &services,
            &resumed.run_id,
            &harness.task_id,
            &harness
                ._root
                .path()
                .join(".praide/runs")
                .join(&resumed.run_id),
            vec![files::PatchEdit::Write {
                path: "journaled.txt".into(),
                content: "merged".into(),
            }],
            "later",
            None,
            &harness.sink,
        )
        .unwrap();
        assert_eq!(later.proposed_edit_count, 2);
        assert_eq!(later.files[0].before.as_deref(), None);
        assert_eq!(later.files[0].after, "merged");
        assert!(files::patch_has_journal(&services, &resumed.run_id, &later.id).unwrap());
        finish_active(&harness, 0);
    }

    #[test]
    fn spawn_failures_fail_only_the_appended_or_reopened_patch() {
        let appended = harness(Duration::from_secs(3), false);
        let initial = start(&appended).unwrap();
        let initial_patch = patch_for(&appended, &initial);
        finish_active(&appended, 0);
        ready_task(&appended);
        appended.fake.fail_spawn.store(true, Ordering::SeqCst);
        let error = start_with_feedback(
            &appended,
            Some(files::RunFeedback {
                text: Some("append".into()),
                attachments: None,
            }),
        )
        .unwrap_err();
        assert_eq!(error.code, ServiceErrorCode::RuntimeUnavailable);
        let patches =
            files::patch_records(&appended.project.services().unwrap(), &initial.run_id).unwrap();
        assert_eq!(patches.len(), 2);
        assert_eq!(patches[0].1.id, initial_patch.id);
        assert_eq!(patches[0].1.status, files::PatchStatus::Applied);
        assert_eq!(patches[1].1.status, files::PatchStatus::Failed);
        assert!(patches[1]
            .1
            .result
            .as_ref()
            .unwrap()
            .reason
            .as_deref()
            .unwrap()
            .contains("Could not start uv"));

        let reopened = harness(Duration::from_secs(3), false);
        let first = start(&reopened).unwrap();
        let failed_patch = patch_for(&reopened, &first);
        finish_active(&reopened, 1);
        ready_task(&reopened);
        reopened.fake.fail_spawn.store(true, Ordering::SeqCst);
        let error = start(&reopened).unwrap_err();
        assert_eq!(error.code, ServiceErrorCode::RuntimeUnavailable);
        let retry_patch = patch_for(&reopened, &reopened.manager.run_get().unwrap().unwrap());
        assert_eq!(retry_patch.id, failed_patch.id);
        assert_eq!(retry_patch.attempt, 2);
        assert_eq!(retry_patch.status, files::PatchStatus::Failed);
        assert!(retry_patch
            .result
            .as_ref()
            .unwrap()
            .reason
            .as_deref()
            .unwrap()
            .contains("Could not start uv"));
    }

    fn wait_outcome(manager: &RunManager) -> RunRecord {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if let Some(record) = manager.run_get().unwrap() {
                if record.outcome.is_some() {
                    return record;
                }
            }
            assert!(Instant::now() < deadline, "run did not finalize");
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn wait_inactive(manager: &RunManager) {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if manager.lock_state().unwrap().active.is_none() {
                return;
            }
            assert!(Instant::now() < deadline, "run did not become inactive");
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn context_attempt(harness: &Harness, run: &RunRecord) -> serde_json::Value {
        let context = rpc::RpcContext {
            run_id: run.run_id.clone(),
            task_id: run.task_id.clone(),
            workflow: run.workflow.clone(),
            project: harness.project.services().unwrap(),
            finish: Arc::new(Mutex::new(None)),
            record: Arc::new(Mutex::new(run.clone())),
            run_directory: harness
                ._root
                .path()
                .join(".praide")
                .join("runs")
                .join(&run.run_id),
            sink: Arc::new(NoopSink),
            version_mismatch: Arc::new(AtomicBool::new(false)),
            trace_path: harness._root.path().join("trace.jsonl"),
            trace_bytes: std::sync::atomic::AtomicU64::new(0),
            models: Arc::new(ModelBroker::with_default_client(
                Arc::new(Registry::default()),
                Arc::new(ModelCallControl::default()),
                harness
                    ._root
                    .path()
                    .join(".praide")
                    .join("runs")
                    .join(&run.run_id),
            )),
        };
        rpc::dispatch(
            &context,
            rpc::RpcRequest {
                id: serde_json::json!(1),
                method: "run.context".into(),
                params: serde_json::json!({}),
            },
        )["result"]["attempt"]
            .clone()
    }

    #[test]
    fn run_context_attempt_is_stable_when_a_task_run_is_reused() {
        let harness = harness(Duration::from_secs(3), false);
        let first = start(&harness).unwrap();
        assert_eq!(context_attempt(&harness, &first), 1);
        finish_active(&harness, 0);
        ready_task(&harness);
        let services = harness.project.services().unwrap();
        let task = services.tasks.get(&harness.task_id).unwrap();
        services
            .tasks
            .set_acceptance_criteria(&task.id, Some("changed input".into()), task.rev)
            .unwrap();
        harness.fake.exit_code.store(-1, Ordering::SeqCst);

        let continued = start(&harness).unwrap();
        assert_eq!(continued.run_id, first.run_id);
        assert_eq!(context_attempt(&harness, &continued), 1);
        harness.manager.run_cancel().unwrap();
        wait_inactive(&harness.manager);
    }

    #[test]
    fn stale_revision_during_finalization_retries_once() {
        let h = harness(Duration::from_secs(3), false);
        let services = h.project.services().unwrap();
        let task = services.tasks.get(&h.task_id).unwrap();
        let task = services
            .tasks
            .add_new_subtask(
                &h.task_id,
                NewSubTask {
                    title: "revision bump".into(),
                    description: None,
                },
                task.rev,
            )
            .unwrap();
        let subtask_id = task.sub_tasks.unwrap()[0].id.clone();
        start(&h).unwrap();
        let control = h.manager.lock_state().unwrap().active.clone().unwrap();
        let tasks = h.project.services().unwrap().tasks.clone();
        let task_id = h.task_id.clone();
        let mut bumped = false;
        finalize_after_guard_with_hook(&h.manager.inner, &control, 0, || {
            if !bumped {
                tasks
                    .set_subtask_status(
                        &task_id,
                        &subtask_id,
                        TaskStatus::NeedsReview,
                        Actor::System,
                    )
                    .unwrap();
                bumped = true;
            }
        });
        control.finalized.store(true, Ordering::SeqCst);
        h.fake.exit_code.store(0, Ordering::SeqCst);
        wait_inactive(&h.manager);

        assert_eq!(
            h.project
                .services()
                .unwrap()
                .tasks
                .get(&h.task_id)
                .unwrap()
                .status,
            crate::types::task::TaskStatus::NeedsReview
        );
        let run = h.manager.run_get().unwrap().unwrap();
        assert_eq!(run.outcome, Some(RunOutcome::NeedsReview));
        assert!(run.reason.is_none());
    }

    #[test]
    fn repeated_stale_revision_persists_task_update_failure_without_panicking() {
        let h = harness(Duration::from_secs(3), false);
        let services = h.project.services().unwrap();
        let task = services.tasks.get(&h.task_id).unwrap();
        let task = services
            .tasks
            .add_new_subtask(
                &h.task_id,
                NewSubTask {
                    title: "revision bump".into(),
                    description: None,
                },
                task.rev,
            )
            .unwrap();
        let subtask_id = task.sub_tasks.unwrap()[0].id.clone();
        start(&h).unwrap();
        let control = h.manager.lock_state().unwrap().active.clone().unwrap();
        let tasks = h.project.services().unwrap().tasks.clone();
        let task_id = h.task_id.clone();
        let mut updates = 0;
        finalize_after_guard_with_hook(&h.manager.inner, &control, 0, || {
            updates += 1;
            tasks
                .set_subtask_status(
                    &task_id,
                    &subtask_id,
                    if updates == 1 {
                        TaskStatus::NeedsReview
                    } else {
                        TaskStatus::Failed
                    },
                    Actor::System,
                )
                .unwrap();
        });
        control.finalized.store(true, Ordering::SeqCst);
        h.fake.exit_code.store(0, Ordering::SeqCst);
        wait_inactive(&h.manager);

        let run = h.manager.run_get().unwrap().unwrap();
        assert_eq!(updates, 2);
        assert!(run
            .reason
            .as_deref()
            .unwrap()
            .starts_with("could not update task:"));
        let path = h
            ._root
            .path()
            .join(".praide/runs")
            .join(&run.run_id)
            .join("run.json");
        let persisted: RunRecord = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        assert_eq!(persisted.reason, run.reason);
        assert_eq!(
            h.project
                .services()
                .unwrap()
                .tasks
                .get(&h.task_id)
                .unwrap()
                .status,
            crate::types::task::TaskStatus::Running
        );
    }

    #[test]
    fn poisoned_record_lock_does_not_prevent_cleanup_or_a_new_run() {
        let h = harness(Duration::from_secs(3), false);
        start(&h).unwrap();
        let control = h.manager.lock_state().unwrap().active.clone().unwrap();
        let record = control.clone();
        let poisoner = thread::spawn(move || {
            let _guard = record.record.lock().unwrap();
            panic!("poison run record lock");
        });
        assert!(poisoner.join().is_err());
        h.fake.exit_code.store(0, Ordering::SeqCst);
        wait_inactive(&h.manager);
        assert_eq!(
            h.manager.run_get().unwrap().unwrap().outcome,
            Some(RunOutcome::NeedsReview)
        );

        h.fake.exit_code.store(-1, Ordering::SeqCst);
        let task = h.project.services().unwrap().tasks.get(&h.task_id).unwrap();
        h.project
            .services()
            .unwrap()
            .tasks
            .set_status(
                &h.task_id,
                crate::types::task::TaskStatus::Ready,
                task.rev,
                Actor::Ui,
            )
            .unwrap();
        let task = h.project.services().unwrap().tasks.get(&h.task_id).unwrap();
        h.project
            .services()
            .unwrap()
            .tasks
            .set_acceptance_criteria(
                &task.id,
                Some("changed before continuation".into()),
                task.rev,
            )
            .unwrap();
        start(&h).unwrap();
        h.manager.run_cancel().unwrap();
        wait_inactive(&h.manager);
    }

    struct StartOnFinishedSink {
        manager: Arc<ManagerInner>,
        project: Arc<ProjectState>,
        attempted: AtomicBool,
        result: Mutex<Option<Result<(), ServiceErrorCode>>>,
    }

    impl EventSink for StartOnFinishedSink {
        fn emit(&self, event: ChangeEvent) {
            let ChangeEvent::RunFinished {
                task_id: Some(task_id),
                ..
            } = event
            else {
                return;
            };
            if self.attempted.swap(true, Ordering::SeqCst) {
                return;
            }
            let project_services = self.project.services().unwrap();
            let task = project_services.tasks.get(&task_id).unwrap();
            project_services
                .tasks
                .set_status(
                    &task_id,
                    crate::types::task::TaskStatus::Ready,
                    task.rev,
                    Actor::Ui,
                )
                .unwrap();
            let task = project_services.tasks.get(&task_id).unwrap();
            project_services
                .tasks
                .set_acceptance_criteria(
                    &task_id,
                    Some("changed before continuation".into()),
                    task.rev,
                )
                .unwrap();
            let task = project_services.tasks.get(&task_id).unwrap();
            let manager = RunManager {
                inner: self.manager.clone(),
            };
            let result = manager
                .run_start(&self.project, task_id, task.rev, Arc::new(NoopSink))
                .map(|_| ())
                .map_err(|error| error.code);
            *self.result.lock().unwrap() = Some(result);
        }
    }

    fn active_rpc_context(harness: &Harness, run: &RunRecord) -> rpc::RpcContext {
        let control = harness
            .manager
            .lock_state()
            .unwrap()
            .active
            .clone()
            .unwrap();
        rpc::RpcContext {
            run_id: run.run_id.clone(),
            task_id: run.task_id.clone(),
            workflow: run.workflow.clone(),
            project: control.project.clone(),
            finish: control.finish.clone(),
            record: control.record.clone(),
            run_directory: control.run_directory.clone(),
            sink: control.sink.clone(),
            version_mismatch: Arc::new(AtomicBool::new(false)),
            trace_path: harness._root.path().join("trace.jsonl"),
            trace_bytes: std::sync::atomic::AtomicU64::new(0),
            models: Arc::new(ModelBroker::with_default_client(
                Arc::new(Registry::default()),
                Arc::new(ModelCallControl::default()),
                control.run_directory.clone(),
            )),
        }
    }

    fn rpc_request(id: u64, method: &str, params: serde_json::Value) -> rpc::RpcRequest {
        rpc::RpcRequest {
            id: serde_json::json!(id),
            method: method.into(),
            params,
        }
    }

    #[test]
    fn fake_launcher_steps_fail_then_retry_resumes_unfinished_subtasks() {
        let harness = harness(Duration::from_secs(3), false);
        let mut task = harness
            .project
            .services()
            .unwrap()
            .tasks
            .get(&harness.task_id)
            .unwrap();
        let mut subtasks = Vec::new();
        for title in ["first", "second", "third"] {
            let subtask = SubTask::new(title);
            task = harness
                .project
                .services()
                .unwrap()
                .tasks
                .add_subtask(&task.id, subtask, task.rev)
                .unwrap();
            subtasks.push(task.sub_tasks.as_ref().unwrap().last().unwrap().clone());
        }

        let first = start(&harness).unwrap();
        let context = active_rpc_context(&harness, &first);
        for (request_id, method, params) in [
            (
                1,
                "step.start",
                serde_json::json!({"subtaskId":subtasks[0].id}),
            ),
            (
                2,
                "step.finish",
                serde_json::json!({"subtaskId":subtasks[0].id,"outcome":"needs_review"}),
            ),
            (
                3,
                "step.start",
                serde_json::json!({"subtaskId":subtasks[1].id}),
            ),
            (
                4,
                "step.finish",
                serde_json::json!({"subtaskId":subtasks[1].id,"outcome":"failed","reason":"step 2 failed"}),
            ),
            (
                5,
                "run.finish",
                serde_json::json!({"outcome":"failed","reason":"step 2 failed"}),
            ),
        ] {
            let response = rpc::dispatch(&context, rpc_request(request_id, method, params));
            assert!(response.get("error").is_none(), "{response}");
        }
        harness.fake.exit_code.store(0, Ordering::SeqCst);
        let first_result = wait_outcome(&harness.manager);
        wait_inactive(&harness.manager);
        assert_eq!(first_result.outcome, Some(RunOutcome::Failed));
        let failed_task = harness
            .project
            .services()
            .unwrap()
            .tasks
            .get(&harness.task_id)
            .unwrap();
        assert_eq!(failed_task.status, TaskStatus::Failed);
        assert_eq!(
            failed_task
                .sub_tasks
                .as_ref()
                .unwrap()
                .iter()
                .map(|item| item.status)
                .collect::<Vec<_>>(),
            [
                TaskStatus::NeedsReview,
                TaskStatus::Failed,
                TaskStatus::Ready
            ]
        );

        harness
            .project
            .services()
            .unwrap()
            .tasks
            .set_status(
                &harness.task_id,
                TaskStatus::Ready,
                failed_task.rev,
                Actor::Ui,
            )
            .unwrap();
        harness.fake.exit_code.store(-1, Ordering::SeqCst);
        let retry = start(&harness).unwrap();
        let retry_context = active_rpc_context(&harness, &retry);
        let resume = rpc::dispatch(
            &retry_context,
            rpc_request(6, "run.context", serde_json::json!({})),
        )["result"]["resume"]
            .clone();
        assert_eq!(
            resume["pending"],
            serde_json::json!([
                {"id":subtasks[1].id,"title":"second","status":"failed"},
                {"id":subtasks[2].id,"title":"third","status":"ready"}
            ])
        );
        assert!(rpc::dispatch(
            &retry_context,
            rpc_request(7, "run.context", serde_json::json!({})),
        )["result"]
            .get("previous")
            .is_none());
        harness.fake.exit_code.store(0, Ordering::SeqCst);
        wait_outcome(&harness.manager);
        wait_inactive(&harness.manager);
    }

    #[test]
    fn finalization_fails_running_subtask_and_closes_open_step() {
        let harness = harness(Duration::from_secs(3), false);
        let mut task = harness
            .project
            .services()
            .unwrap()
            .tasks
            .get(&harness.task_id)
            .unwrap();
        let subtask = SubTask::new("unfinished");
        task = harness
            .project
            .services()
            .unwrap()
            .tasks
            .add_subtask(&task.id, subtask.clone(), task.rev)
            .unwrap();
        let subtask = task.sub_tasks.as_ref().unwrap()[0].clone();

        let run = start(&harness).unwrap();
        let context = active_rpc_context(&harness, &run);
        let response = rpc::dispatch(
            &context,
            rpc_request(1, "step.start", serde_json::json!({"subtaskId":subtask.id})),
        );
        assert!(response.get("error").is_none());
        let control = harness
            .manager
            .lock_state()
            .unwrap()
            .active
            .clone()
            .unwrap();
        finalize_after_guard(&harness.manager.inner, &control, 9);
        control.finalized.store(true, Ordering::SeqCst);
        harness.fake.exit_code.store(0, Ordering::SeqCst);
        wait_inactive(&harness.manager);

        let finalized_task = harness
            .project
            .services()
            .unwrap()
            .tasks
            .get(&harness.task_id)
            .unwrap();
        assert_eq!(finalized_task.status, TaskStatus::Failed);
        assert_eq!(
            finalized_task.sub_tasks.as_ref().unwrap()[0].status,
            TaskStatus::Failed
        );
        let finalized_run: RunRecord = serde_json::from_slice(
            &fs::read(
                harness
                    ._root
                    .path()
                    .join(".praide/runs")
                    .join(&run.run_id)
                    .join("run.json"),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            finalized_run.steps[0].reason.as_deref(),
            Some("step not finished")
        );
        assert_eq!(finalized_run.steps[0].outcome, Some(RunOutcome::Failed));
        let finalized_patch = patch_for(&harness, &run);
        assert_eq!(finalized_patch.status, files::PatchStatus::Failed);
        assert_eq!(
            finalized_patch.steps[0]
                .result
                .as_ref()
                .and_then(|result| result.reason.as_deref()),
            Some("step not finished")
        );
        assert_eq!(finalized_patch.rev, 4);
        assert_eq!(task.sub_tasks.unwrap()[0].status, TaskStatus::Ready);
    }

    #[test]
    fn run_finished_sink_can_start_another_run() {
        let h = harness(Duration::from_secs(3), false);
        let sink = Arc::new(StartOnFinishedSink {
            manager: h.manager.inner.clone(),
            project: h.project.clone(),
            attempted: AtomicBool::new(false),
            result: Mutex::new(None),
        });
        let task = h.project.services().unwrap().tasks.get(&h.task_id).unwrap();
        h.manager
            .run_start(&h.project, task.id, task.rev, sink.clone())
            .unwrap();
        h.fake.exit_code.store(0, Ordering::SeqCst);
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if sink.result.lock().unwrap().is_some() {
                break;
            }
            assert!(Instant::now() < deadline, "finish sink did not start a run");
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(*sink.result.lock().unwrap(), Some(Ok(())));
        wait_inactive(&h.manager);
    }

    #[test]
    fn run_finish_needs_review_is_applied_after_exit() {
        let h = harness(Duration::from_secs(3), false);
        let run = start(&h).unwrap();
        let patch = patch_for(&h, &run);
        assert_eq!(patch.status, files::PatchStatus::Running);
        assert_eq!(patch.attempt, 1);
        let input = patch.input.unwrap();
        assert_eq!(input.kind, files::PatchInputKind::Task);
        assert!(input.text.is_empty());
        assert_eq!(input.task_rev, run.task_snapshot.rev);
        let task = h.project.services().unwrap().tasks.get(&h.task_id).unwrap();
        assert_eq!(input.task_hash, task_hash(&task).unwrap());
        let control = h.manager.lock_state().unwrap().active.clone().unwrap();
        *control.finish.lock().unwrap() = Some(rpc::FinishRequest {
            outcome: RunOutcome::NeedsReview,
            summary: Some("review".into()),
            reason: None,
        });
        h.fake.exit_code.store(0, Ordering::SeqCst);
        let record = wait_outcome(&h.manager);
        wait_inactive(&h.manager);
        assert_eq!(record.outcome, Some(RunOutcome::NeedsReview));
        assert_eq!(record.summary.as_deref(), Some("review"));
        assert_eq!(
            h.project
                .services()
                .unwrap()
                .tasks
                .get(&h.task_id)
                .unwrap()
                .status,
            crate::types::task::TaskStatus::NeedsReview
        );
        let patch = patch_for(&h, &run);
        assert_eq!(patch.status, files::PatchStatus::Applied);
        assert_eq!(patch.rev, 2);
        assert_eq!(
            patch.result.as_ref().map(|result| result.outcome),
            Some(files::PatchResultOutcome::NeedsReview)
        );
        assert!(h.sink.events().iter().any(|event| matches!(
            event,
            ChangeEvent::PatchUpdated(summary)
                if summary.id == patch.id
                    && summary.rev == patch.rev
                    && summary.status == files::PatchStatus::Applied
        )));
    }

    #[test]
    fn needs_review_with_files_leaves_the_single_run_patch_pending() {
        let h = harness(Duration::from_secs(3), false);
        let run = start(&h).unwrap();
        let context = active_rpc_context(&h, &run);
        let response = rpc::dispatch(
            &context,
            rpc_request(
                1,
                "patch.propose",
                serde_json::json!({
                    "title":"response",
                    "summary":"first summary",
                    "edits":[{"op":"write","path":"response.txt","content":"answer"}]
                }),
            ),
        );
        assert!(response.get("result").is_some(), "{response}");
        assert_eq!(
            files::patch_list(&h.project.services().unwrap(), &run.run_id)
                .unwrap()
                .len(),
            1
        );
        h.fake.exit_code.store(0, Ordering::SeqCst);
        wait_outcome(&h.manager);
        wait_inactive(&h.manager);
        let patch = patch_for(&h, &run);
        assert_eq!(patch.status, files::PatchStatus::Pending);
        assert_eq!(patch.title, "response");
        assert_eq!(patch.summary.as_deref(), Some("first summary"));
        assert_eq!(patch.rev, 3);
    }

    #[test]
    fn run_finish_hang_is_killed_after_grace_and_keeps_requested_status() {
        let h = harness_with_grace(Duration::from_secs(3), Duration::from_millis(40), false);
        let run = start(&h).unwrap();
        let control = h.manager.lock_state().unwrap().active.clone().unwrap();
        *control.finish.lock().unwrap() = Some(rpc::FinishRequest {
            outcome: RunOutcome::Failed,
            summary: Some("finished".into()),
            reason: Some("workflow requested failure".into()),
        });

        let record = wait_outcome(&h.manager);
        wait_inactive(&h.manager);
        assert_eq!(record.outcome, Some(RunOutcome::Failed));
        assert_eq!(record.reason.as_deref(), Some("workflow requested failure"));
        assert_eq!(record.summary.as_deref(), Some("finished"));
        assert_eq!(h.fake.exit_code.load(Ordering::SeqCst), 137);
        assert_eq!(
            h.project
                .services()
                .unwrap()
                .tasks
                .get(&h.task_id)
                .unwrap()
                .status,
            crate::types::task::TaskStatus::Failed
        );
        assert_eq!(patch_for(&h, &run).status, files::PatchStatus::Failed);
    }

    #[test]
    fn run_finish_outcome_wins_over_nonzero_process_exit() {
        let h = harness_with_grace(Duration::from_secs(3), Duration::from_millis(100), false);
        start(&h).unwrap();
        let control = h.manager.lock_state().unwrap().active.clone().unwrap();
        *control.finish.lock().unwrap() = Some(rpc::FinishRequest {
            outcome: RunOutcome::NeedsReview,
            summary: Some("ready for review".into()),
            reason: None,
        });
        h.fake.exit_code.store(1, Ordering::SeqCst);

        let record = wait_outcome(&h.manager);
        wait_inactive(&h.manager);
        assert_eq!(record.outcome, Some(RunOutcome::NeedsReview));
        assert_eq!(record.summary.as_deref(), Some("ready for review"));
        assert_eq!(
            h.project
                .services()
                .unwrap()
                .tasks
                .get(&h.task_id)
                .unwrap()
                .status,
            crate::types::task::TaskStatus::NeedsReview
        );
        assert_eq!(patch_for(&h, &record).status, files::PatchStatus::Applied);
    }

    #[test]
    fn normal_exit_and_nonzero_exit_finalize_expected_status() {
        let normal = harness(Duration::from_secs(3), false);
        let project_run = start(&normal).unwrap();
        assert_eq!(project_run.workflow, "project");
        assert_eq!(project_run.source, workflows::WorkflowSource::Project);
        normal.fake.exit_code.store(0, Ordering::SeqCst);
        let normal_record = wait_outcome(&normal.manager);
        wait_inactive(&normal.manager);
        assert_eq!(normal_record.outcome, Some(RunOutcome::NeedsReview));
        assert_eq!(
            patch_for(&normal, &normal_record).status,
            files::PatchStatus::Applied
        );

        let failed = harness(Duration::from_secs(3), false);
        start(&failed).unwrap();
        failed.fake.exit_code.store(1, Ordering::SeqCst);
        let record = wait_outcome(&failed.manager);
        wait_inactive(&failed.manager);
        assert_eq!(record.outcome, Some(RunOutcome::Failed));
        assert_eq!(record.reason.as_deref(), Some("exit code 1"));
        assert_eq!(
            patch_for(&failed, &record).status,
            files::PatchStatus::Failed
        );
    }

    #[test]
    fn no_entry_requires_choice_without_starting_task_then_runs_the_chosen_bundled_workflow() {
        let h = no_entry_harness();
        let task = h.project.services().unwrap().tasks.get(&h.task_id).unwrap();
        let error = h
            .manager
            .run_start(
                &h.project,
                task.id.clone(),
                task.rev,
                Arc::new(h.sink.clone()),
            )
            .unwrap_err();
        assert_eq!(error.code, ServiceErrorCode::WorkflowChoiceRequired);
        assert_eq!(
            h.project
                .services()
                .unwrap()
                .tasks
                .get(&h.task_id)
                .unwrap()
                .status,
            TaskStatus::Ready
        );

        h.manager.workflow_choose(&h.project, "bundled").unwrap();
        let record = h
            .manager
            .run_start(&h.project, task.id, task.rev, Arc::new(h.sink.clone()))
            .unwrap();
        assert_eq!(record.workflow, "bundled");
        assert_eq!(record.source, workflows::WorkflowSource::Bundled);
        assert!(h
            .fake
            .script
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .ends_with(Path::new("sdk/python/workflows/main.py")));
        h.fake.exit_code.store(0, Ordering::SeqCst);
        assert_eq!(
            wait_outcome(&h.manager).outcome,
            Some(RunOutcome::NeedsReview)
        );
    }

    #[test]
    fn project_choice_survives_run_start_when_project_becomes_ok() {
        let h = no_entry_harness();
        h.manager.workflow_choose(&h.project, "bundled").unwrap();
        let entry = h._root.path().join(".praide/workflows/main.py");
        fs::write(&entry, "pass").unwrap();
        let status = h.manager.workflow_status(&h.project).unwrap();
        assert_eq!(status.active, Some(workflows::WorkflowSource::Bundled));
        assert_eq!(status.choice, Some(workflows::WorkflowSource::Bundled));
        assert_eq!(
            status.active_via,
            Some(workflows::WorkflowActiveVia::Chosen)
        );
        let task = h.project.services().unwrap().tasks.get(&h.task_id).unwrap();
        let record = h
            .manager
            .run_start(
                &h.project,
                task.id.clone(),
                task.rev,
                Arc::new(h.sink.clone()),
            )
            .unwrap();
        assert_eq!(record.source, workflows::WorkflowSource::Bundled);
        h.fake.exit_code.store(0, Ordering::SeqCst);
        let _ = wait_outcome(&h.manager);
        let choices: serde_json::Value =
            serde_json::from_slice(&fs::read(h._data.path().join("workflow-choice.json")).unwrap())
                .unwrap();
        let root_key = h
            ._root
            .path()
            .canonicalize()
            .unwrap()
            .to_string_lossy()
            .to_string();
        assert_eq!(choices[&root_key]["scope"], "bundled");
        assert_eq!(
            h.project
                .services()
                .unwrap()
                .tasks
                .get(&h.task_id)
                .unwrap()
                .status,
            TaskStatus::NeedsReview
        );
    }

    #[test]
    fn global_choice_overrides_project_and_run_start_uses_global() {
        let mut h = harness(Duration::from_secs(30), false);
        let global_parent = tempdir().unwrap();
        let global = global_parent.path().join("workflows");
        fs::create_dir_all(&global).unwrap();
        fs::write(global.join("main.py"), "pass").unwrap();
        Arc::get_mut(&mut h.manager.inner)
            .unwrap()
            .global_workflows_dir = Some(global);
        h.manager.workflow_choose(&h.project, "global").unwrap();
        let status = h.manager.workflow_status(&h.project).unwrap();
        assert_eq!(status.active, Some(workflows::WorkflowSource::Global));
        assert_eq!(
            status.active_via,
            Some(workflows::WorkflowActiveVia::Chosen)
        );
        let task = h.project.services().unwrap().tasks.get(&h.task_id).unwrap();
        let run = h
            .manager
            .run_start(&h.project, task.id, task.rev, Arc::new(h.sink.clone()))
            .unwrap();
        assert_eq!(run.source, workflows::WorkflowSource::Global);
        h.fake.exit_code.store(0, Ordering::SeqCst);
        let _ = wait_outcome(&h.manager);
    }

    #[test]
    fn unusable_global_choice_stops_run_start_without_task_changes() {
        let mut h = harness(Duration::from_secs(30), false);
        let global_parent = tempdir().unwrap();
        let global = global_parent.path().join("workflows");
        fs::create_dir_all(&global).unwrap();
        fs::write(global.join("main.py"), "pass").unwrap();
        Arc::get_mut(&mut h.manager.inner)
            .unwrap()
            .global_workflows_dir = Some(global.clone());
        h.manager.workflow_choose(&h.project, "global").unwrap();
        fs::remove_dir_all(&global).unwrap();
        let before = h.project.services().unwrap().tasks.get(&h.task_id).unwrap();
        let status = h.manager.workflow_status(&h.project).unwrap();
        assert_eq!(status.active, None);
        assert!(status.needs_choice);
        assert_eq!(status.choice, None);
        assert!(status.choice_issue.is_some());
        let error = h
            .manager
            .run_start(
                &h.project,
                before.id.clone(),
                before.rev,
                Arc::new(h.sink.clone()),
            )
            .unwrap_err();
        assert_eq!(error.code, ServiceErrorCode::WorkflowChoiceRequired);
        let after = h.project.services().unwrap().tasks.get(&h.task_id).unwrap();
        assert_eq!(after.rev, before.rev);
        assert_eq!(after.status, before.status);
    }

    #[test]
    fn workflow_make_global_refuses_while_run_is_active() {
        let h = harness(Duration::from_secs(30), false);
        let task = h.project.services().unwrap().tasks.get(&h.task_id).unwrap();
        h.manager
            .run_start(&h.project, task.id, task.rev, Arc::new(h.sink.clone()))
            .unwrap();
        let error = h
            .manager
            .workflow_make_global(&h.project, None)
            .unwrap_err();
        assert_eq!(error.code, ServiceErrorCode::RunActive);
        h.fake.exit_code.store(0, Ordering::SeqCst);
        let _ = wait_outcome(&h.manager);
    }

    #[test]
    fn project_workflow_creation_clears_a_remembered_choice() {
        let h = no_entry_harness();
        h.manager.workflow_choose(&h.project, "bundled").unwrap();
        let created = h
            .manager
            .workflow_create(&h.project, "project", "blank")
            .unwrap();
        assert_eq!(created.entry, ".praide/workflows/main.py");
        let choices: serde_json::Value =
            serde_json::from_slice(&fs::read(h._data.path().join("workflow-choice.json")).unwrap())
                .unwrap();
        let root_key = h
            ._root
            .path()
            .canonicalize()
            .unwrap()
            .to_string_lossy()
            .to_string();
        assert!(choices.get(&root_key).is_none());
    }

    #[test]
    fn workflow_choice_commands_require_an_open_project() {
        let projects = ProjectState::default();
        let manager = RunManager::default();
        assert_eq!(
            manager
                .workflow_choose(&projects, "bundled")
                .unwrap_err()
                .code,
            ServiceErrorCode::NoProject
        );
        assert_eq!(
            manager.workflow_choice_clear(&projects).unwrap_err().code,
            ServiceErrorCode::NoProject
        );
    }

    #[test]
    #[ignore = "requires uv and executes the bundled workflow in a real Python process"]
    fn ignored_no_entry_project_runs_the_remembered_bundled_workflow_with_uv() {
        let root = tempdir().unwrap();
        let data = tempdir().unwrap();
        let resources = tempdir().unwrap();
        let resource_sdk = resources.path().join("sdk").join("python");
        let resource_praide = resource_sdk.join("praide");
        let resource_workflows = resource_sdk.join("workflows");
        fs::create_dir_all(&resource_praide).unwrap();
        fs::create_dir_all(&resource_workflows).unwrap();
        let source_sdk = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("sdk")
            .join("python");
        fs::copy(
            source_sdk.join("praide").join("__init__.py"),
            resource_praide.join("__init__.py"),
        )
        .unwrap();
        fs::write(
            resource_workflows.join(workflows::ENTRY_FILE),
            "from praide import run\n\nrun.context()\nrun.finish(\"needs_review\")\n",
        )
        .unwrap();
        let project = root.path().join(".praide/workflows");
        fs::create_dir_all(&project).unwrap();
        fs::write(project.join("helper.py"), "pass").unwrap();
        let projects = ProjectState::default();
        projects.open(root.path(), NoopSink).unwrap();
        let task = projects
            .services()
            .unwrap()
            .tasks
            .create(crate::types::task::TaskItem::new("uv integration"))
            .unwrap();
        let manager = RunManager::with_options(
            Arc::new(SystemLauncher),
            Duration::from_secs(120),
            Some(data.path().to_path_buf()),
            PathBuf::from(env!("CARGO_MANIFEST_DIR")),
            Some(resources.path().to_path_buf()),
        );
        manager.workflow_choose(&projects, "bundled").unwrap();
        let record = manager
            .run_start(&projects, task.id, task.rev, Arc::new(NoopSink))
            .unwrap();
        assert_eq!(record.source, workflows::WorkflowSource::Bundled);
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            if let Some(record) = manager.run_get().unwrap() {
                if record.outcome.is_some() {
                    assert_eq!(record.outcome, Some(RunOutcome::NeedsReview));
                    return;
                }
            }
            assert!(Instant::now() < deadline, "real uv workflow did not finish");
            thread::sleep(Duration::from_millis(100));
        }
    }

    #[test]
    fn cancel_timeout_and_project_close_fail_the_run() {
        let cancelled = harness(Duration::from_secs(3), false);
        start(&cancelled).unwrap();
        cancelled.manager.run_cancel().unwrap();
        assert_eq!(
            wait_outcome(&cancelled.manager).reason.as_deref(),
            Some("cancelled")
        );

        let timed = harness(Duration::from_millis(30), false);
        start(&timed).unwrap();
        assert_eq!(
            wait_outcome(&timed.manager).reason.as_deref(),
            Some("timeout")
        );

        let closed = harness(Duration::from_secs(3), false);
        start(&closed).unwrap();
        closed
            .manager
            .cancel_for_project_change("project closed")
            .unwrap();
        assert_eq!(
            wait_outcome(&closed.manager).reason.as_deref(),
            Some("project closed")
        );
    }

    #[test]
    fn spawn_failure_fails_task_and_returns_runtime_error() {
        let h = harness(Duration::from_secs(3), true);
        assert_eq!(
            start(&h).unwrap_err().code,
            ServiceErrorCode::RuntimeUnavailable
        );
        assert_eq!(
            h.project
                .services()
                .unwrap()
                .tasks
                .get(&h.task_id)
                .unwrap()
                .status,
            crate::types::task::TaskStatus::Failed
        );
        let run = h.manager.run_get().unwrap().unwrap();
        let patch = patch_for(&h, &run);
        assert_eq!(patch.status, files::PatchStatus::Failed);
        assert_eq!(patch.rev, 2);
        assert_eq!(
            patch
                .result
                .as_ref()
                .and_then(|result| result.reason.as_deref()),
            Some("Could not start uv: uv missing")
        );
        assert!(h.sink.events().iter().any(|event| matches!(
            event,
            ChangeEvent::PatchUpdated(summary)
                if summary.id == patch.id
                    && summary.rev == patch.rev
                    && summary.status == files::PatchStatus::Failed
        )));
    }

    #[test]
    fn missing_sdk_dir_returns_runtime_unavailable_with_task_untouched() {
        let h = harness(Duration::from_secs(3), false);
        let empty_manifest = tempdir().unwrap();
        let manager = RunManager::with_options(
            Arc::new(FakeLauncher {
                state: h.fake.clone(),
            }),
            Duration::from_secs(3),
            Some(h._data.path().to_path_buf()),
            empty_manifest.path().to_path_buf(),
            None,
        );
        let services = h.project.services().unwrap();
        let task = services.tasks.get(&h.task_id).unwrap();
        let events_before = h.sink.events().len();

        let error = manager
            .run_start_with_feedback(
                &h.project,
                h.task_id.clone(),
                task.rev,
                None,
                Arc::new(Registry::default()),
                Arc::new(h.sink.clone()),
            )
            .unwrap_err();

        assert_eq!(error.code, ServiceErrorCode::RuntimeUnavailable);
        let after = services.tasks.get(&h.task_id).unwrap();
        assert_eq!(after.rev, task.rev, "sdk: rev must not change");
        assert_eq!(after.status, task.status, "sdk: status must not change");
        assert_eq!(h.sink.events().len(), events_before, "sdk: no events");
        assert!(!h._root.path().join(".praide/runs").exists());
    }

    #[test]
    fn missing_uv_returns_runtime_unavailable_with_task_untouched() {
        // Covers all four accepted-task statuses. For each one the task's rev,
        // status and event list must be unchanged by a failed run_start, and no
        // new run directory or patch file must be created.

        // Helper: snapshot the filesystem under .praide/runs for a project.
        fn run_dir_snapshot(root: &std::path::Path) -> Vec<(std::path::PathBuf, Vec<u8>)> {
            let runs = root.join(".praide").join("runs");
            let mut entries: Vec<(std::path::PathBuf, Vec<u8>)> = Vec::new();
            if let Ok(rd) = fs::read_dir(&runs) {
                for entry in rd.flatten() {
                    let path = entry.path();
                    if path.is_file() {
                        let bytes = fs::read(&path).unwrap_or_default();
                        entries.push((path, bytes));
                    } else if let Ok(inner) = fs::read_dir(&path) {
                        for ie in inner.flatten() {
                            let p = ie.path();
                            if p.is_file() {
                                let b = fs::read(&p).unwrap_or_default();
                                entries.push((p, b));
                            }
                        }
                    }
                }
            }
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            entries
        }

        // ── ready ────────────────────────────────────────────────────────────
        {
            let h = harness(Duration::from_secs(3), false);
            let services = h.project.services().unwrap();
            let task_before = services.tasks.get(&h.task_id).unwrap();
            assert_eq!(task_before.status, TaskStatus::Ready);
            let events_before = h.sink.events().len();
            let snapshot_before = run_dir_snapshot(h._root.path());

            h.fake.fail_locate.store(true, Ordering::SeqCst);
            let error = start(&h).unwrap_err();

            assert_eq!(error.code, ServiceErrorCode::RuntimeUnavailable);
            let task_after = services.tasks.get(&h.task_id).unwrap();
            assert_eq!(task_after.rev, task_before.rev, "ready: rev changed");
            assert_eq!(
                task_after.status,
                TaskStatus::Ready,
                "ready: status changed"
            );
            assert_eq!(
                h.sink.events().len(),
                events_before,
                "ready: unexpected events"
            );
            assert_eq!(
                run_dir_snapshot(h._root.path()),
                snapshot_before,
                "ready: run directory changed"
            );
        }

        // ── needs_review ─────────────────────────────────────────────────────
        {
            let h = harness(Duration::from_secs(3), false);
            let _first = start(&h).unwrap();
            finish_active(&h, 0); // task -> needs_review
            let services = h.project.services().unwrap();
            // Edit the task so decide() produces TaskChanged (not Validation).
            let nr = services.tasks.get(&h.task_id).unwrap();
            services
                .tasks
                .update(
                    &h.task_id,
                    crate::services::task_service::TaskPatch {
                        title: Some("changed for needs_review uv test".into()),
                        ..Default::default()
                    },
                    nr.rev,
                )
                .unwrap();
            let task_before = services.tasks.get(&h.task_id).unwrap();
            assert_eq!(task_before.status, TaskStatus::NeedsReview);
            let events_before = h.sink.events().len();
            let snapshot_before = run_dir_snapshot(h._root.path());

            h.fake.fail_locate.store(true, Ordering::SeqCst);
            h.fake.exit_code.store(-1, Ordering::SeqCst);
            let error = h
                .manager
                .run_start_with_feedback(
                    &h.project,
                    h.task_id.clone(),
                    task_before.rev,
                    None,
                    Arc::new(Registry::default()),
                    Arc::new(h.sink.clone()),
                )
                .unwrap_err();

            assert_eq!(
                error.code,
                ServiceErrorCode::RuntimeUnavailable,
                "needs_review: wrong code"
            );
            let task_after = services.tasks.get(&h.task_id).unwrap();
            assert_eq!(task_after.rev, task_before.rev, "needs_review: rev changed");
            assert_eq!(
                task_after.status,
                TaskStatus::NeedsReview,
                "needs_review: status changed"
            );
            assert_eq!(
                h.sink.events().len(),
                events_before,
                "needs_review: unexpected events"
            );
            assert_eq!(
                run_dir_snapshot(h._root.path()),
                snapshot_before,
                "needs_review: run directory changed"
            );
        }

        // ── completed ────────────────────────────────────────────────────────
        {
            let h = harness(Duration::from_secs(3), false);
            let _first = start(&h).unwrap();
            finish_active(&h, 0);
            let services = h.project.services().unwrap();
            let nr = services.tasks.get(&h.task_id).unwrap();
            services
                .tasks
                .set_status(&h.task_id, TaskStatus::Completed, nr.rev, Actor::Ui)
                .unwrap();
            let task_before = services.tasks.get(&h.task_id).unwrap();
            assert_eq!(task_before.status, TaskStatus::Completed);
            let events_before = h.sink.events().len();
            let snapshot_before = run_dir_snapshot(h._root.path());

            h.fake.fail_locate.store(true, Ordering::SeqCst);
            h.fake.exit_code.store(-1, Ordering::SeqCst);
            // Supply feedback so decide() returns AppendFeedback (not Validation).
            let error = h
                .manager
                .run_start_with_feedback(
                    &h.project,
                    h.task_id.clone(),
                    task_before.rev,
                    Some(files::RunFeedback {
                        text: Some("follow up".into()),
                        attachments: None,
                    }),
                    Arc::new(Registry::default()),
                    Arc::new(h.sink.clone()),
                )
                .unwrap_err();

            assert_eq!(
                error.code,
                ServiceErrorCode::RuntimeUnavailable,
                "completed: wrong code"
            );
            let task_after = services.tasks.get(&h.task_id).unwrap();
            assert_eq!(task_after.rev, task_before.rev, "completed: rev changed");
            assert_eq!(
                task_after.status,
                TaskStatus::Completed,
                "completed: status changed"
            );
            assert_eq!(
                h.sink.events().len(),
                events_before,
                "completed: unexpected events"
            );
            assert_eq!(
                run_dir_snapshot(h._root.path()),
                snapshot_before,
                "completed: run directory changed"
            );
        }

        // ── failed ───────────────────────────────────────────────────────────
        {
            let h = harness(Duration::from_secs(3), false);
            let _first = start(&h).unwrap();
            finish_active(&h, 1); // task -> failed
            let services = h.project.services().unwrap();
            let task_before = services.tasks.get(&h.task_id).unwrap();
            assert_eq!(task_before.status, TaskStatus::Failed);
            let events_before = h.sink.events().len();
            let snapshot_before = run_dir_snapshot(h._root.path());

            h.fake.fail_locate.store(true, Ordering::SeqCst);
            h.fake.exit_code.store(-1, Ordering::SeqCst);
            let error = h
                .manager
                .run_start_with_feedback(
                    &h.project,
                    h.task_id.clone(),
                    task_before.rev,
                    None,
                    Arc::new(Registry::default()),
                    Arc::new(h.sink.clone()),
                )
                .unwrap_err();

            assert_eq!(error.code, ServiceErrorCode::RuntimeUnavailable);
            let task_after = services.tasks.get(&h.task_id).unwrap();
            assert_eq!(task_after.rev, task_before.rev, "failed: rev changed");
            assert_eq!(
                task_after.status,
                TaskStatus::Failed,
                "failed: status changed"
            );
            assert_eq!(
                h.sink.events().len(),
                events_before,
                "failed: unexpected events"
            );
            assert_eq!(
                run_dir_snapshot(h._root.path()),
                snapshot_before,
                "failed: run directory changed"
            );
        }
    }

    #[test]
    fn untrusted_or_edited_workflow_leaves_task_ready() {
        let h = harness(Duration::from_secs(3), false);
        fs::remove_file(h._data.path().join("workflow-trust.json")).unwrap();
        let error = start(&h).unwrap_err();
        assert_eq!(error.code, ServiceErrorCode::TrustRequired);
        assert_eq!(
            error.message,
            "Workflows in this project are not trusted. Review them in Settings."
        );
        assert_eq!(
            h.project
                .services()
                .unwrap()
                .tasks
                .get(&h.task_id)
                .unwrap()
                .status,
            crate::types::task::TaskStatus::Ready
        );

        let workflow =
            workflows::resolve_active_with_dirs(h._root.path(), Some(h._data.path()), None, None)
                .unwrap();
        workflows::trust(h._root.path(), &workflow.script_hash, Some(h._data.path())).unwrap();
        fs::write(
            h._root.path().join(".praide/workflows/helper.py"),
            "VALUE = 1",
        )
        .unwrap();
        let error = start(&h).unwrap_err();
        assert_eq!(error.code, ServiceErrorCode::TrustRequired);
        assert_eq!(
            error.message,
            "Workflows in this project are not trusted. Review them in Settings."
        );
        assert_eq!(
            h.project
                .services()
                .unwrap()
                .tasks
                .get(&h.task_id)
                .unwrap()
                .status,
            crate::types::task::TaskStatus::Ready
        );
    }

    #[test]
    fn bundled_and_global_runs_start_without_project_approval() {
        let layout = tempdir().unwrap();
        let manifest_dir = layout.path().join("repo").join("src-tauri");
        let sdk_dir = manifest_dir.join("..").join("sdk").join("python");
        let bundled_dir = sdk_dir.join("workflows");
        fs::create_dir_all(&sdk_dir).unwrap();
        fs::create_dir_all(&bundled_dir).unwrap();
        fs::write(bundled_dir.join(workflows::ENTRY_FILE), "pass").unwrap();

        for expected_source in [
            workflows::WorkflowSource::Bundled,
            workflows::WorkflowSource::Global,
        ] {
            let root = tempdir().unwrap();
            let data = tempdir().unwrap();
            let global_root = tempdir().unwrap();
            let global_dir = global_root.path().join("praide").join("workflows");
            if expected_source == workflows::WorkflowSource::Global {
                fs::create_dir_all(&global_dir).unwrap();
                fs::write(global_dir.join(workflows::ENTRY_FILE), "pass").unwrap();
            }
            let projects = ProjectState::default();
            projects.open(root.path(), NoopSink).unwrap();
            let task = projects
                .services()
                .unwrap()
                .tasks
                .create(crate::types::task::TaskItem::new("trusted source"))
                .unwrap();
            let fake = Arc::new(FakeState {
                exit_code: AtomicI32::new(-1),
                fail_spawn: AtomicBool::new(false),
                fail_locate: AtomicBool::new(false),
                script: Mutex::new(None),
            });
            let mut manager = RunManager::with_options(
                Arc::new(FakeLauncher { state: fake }),
                Duration::from_secs(3),
                Some(data.path().to_path_buf()),
                manifest_dir.clone(),
                None,
            );
            Arc::get_mut(&mut manager.inner)
                .unwrap()
                .global_workflows_dir = Some(global_dir);
            let run = manager
                .run_start(&projects, task.id, task.rev, Arc::new(NoopSink))
                .unwrap();
            assert_eq!(run.source, expected_source);
            assert_eq!(run.workflow, workflow_source_label(expected_source));
            manager.run_cancel().unwrap();
            wait_inactive(&manager);
        }
    }

    #[test]
    fn project_trust_commands_require_an_open_project() {
        let manager = RunManager::default();
        let projects = ProjectState::default();
        assert_eq!(
            manager.workspace_trust_status(&projects).unwrap_err().code,
            ServiceErrorCode::NoProject
        );
        assert_eq!(
            manager.workspace_trust(&projects, "hash").unwrap_err().code,
            ServiceErrorCode::NoProject
        );
        assert_eq!(
            manager.workspace_trust_revoke(&projects).unwrap_err().code,
            ServiceErrorCode::NoProject
        );
    }

    #[test]
    fn active_run_blocks_second_start_and_user_status_is_not_overwritten() {
        let h = harness(Duration::from_secs(3), false);
        start(&h).unwrap();
        let task = h.project.services().unwrap().tasks.get(&h.task_id).unwrap();
        assert_eq!(
            h.manager
                .run_start(
                    &h.project,
                    task.id.clone(),
                    task.rev,
                    Arc::new(h.sink.clone())
                )
                .unwrap_err()
                .code,
            ServiceErrorCode::RunActive
        );
        h.project
            .services()
            .unwrap()
            .tasks
            .complete(&h.task_id, task.rev)
            .unwrap();
        h.fake.exit_code.store(0, Ordering::SeqCst);
        wait_outcome(&h.manager);
        assert_eq!(
            h.project
                .services()
                .unwrap()
                .tasks
                .get(&h.task_id)
                .unwrap()
                .status,
            crate::types::task::TaskStatus::Completed
        );
    }

    #[test]
    fn failed_start_clears_a_poisoned_state_reservation() {
        let h = harness(Duration::from_secs(3), false);
        let inner = h.manager.inner.clone();
        let poisoner = thread::spawn(move || {
            let _state = inner.state.lock().unwrap();
            panic!("poison run manager state lock");
        });
        assert!(poisoner.join().is_err());

        let workflow_dir = h._root.path().join(".praide/workflows");
        fs::remove_file(workflow_dir.join(workflows::ENTRY_FILE)).unwrap();
        fs::write(workflow_dir.join("helper.py"), "pass").unwrap();
        let task = h.project.services().unwrap().tasks.get(&h.task_id).unwrap();
        let error = h
            .manager
            .run_start(
                &h.project,
                task.id.clone(),
                task.rev,
                Arc::new(h.sink.clone()),
            )
            .unwrap_err();
        assert_eq!(error.code, ServiceErrorCode::WorkflowChoiceRequired);
        assert_eq!(
            error.message,
            "This project's workflows folder has no main.py. Choose which workflow to use."
        );
        assert!(!h.manager.lock_state().unwrap().starting);

        fs::remove_file(workflow_dir.join("helper.py")).unwrap();
        fs::write(workflow_dir.join(workflows::ENTRY_FILE), "pass").unwrap();
        let workflow =
            workflows::resolve_active_with_dirs(h._root.path(), Some(h._data.path()), None, None)
                .unwrap();
        workflows::trust(h._root.path(), &workflow.script_hash, Some(h._data.path())).unwrap();
        start(&h).unwrap();
        assert!(h.manager.lock_state().unwrap().active.is_some());
        h.manager.run_cancel().unwrap();
        wait_inactive(&h.manager);
    }

    #[test]
    fn post_spawn_startup_error_kills_child_and_fails_task() {
        let h = harness(Duration::from_secs(3), false);
        let task = h.project.services().unwrap().tasks.get(&h.task_id).unwrap();
        let error = h
            .manager
            .run_start_with_hooks(
                &h.project,
                task.id,
                task.rev,
                Arc::new(h.sink.clone()),
                || {
                    Err(ServiceError::new(
                        ServiceErrorCode::Io,
                        "forced error after spawn",
                    ))
                },
                || {},
            )
            .unwrap_err();

        assert_eq!(error.code, ServiceErrorCode::Io);
        assert_eq!(h.fake.exit_code.load(Ordering::SeqCst), 137);
        assert_eq!(
            h.project
                .services()
                .unwrap()
                .tasks
                .get(&h.task_id)
                .unwrap()
                .status,
            crate::types::task::TaskStatus::Failed
        );
        assert!(h.manager.lock_state().unwrap().active.is_none());
    }

    #[test]
    fn startup_cancel_and_project_close_are_applied_after_activation() {
        let cancelled = harness(Duration::from_secs(3), false);
        let task = cancelled
            .project
            .services()
            .unwrap()
            .tasks
            .get(&cancelled.task_id)
            .unwrap();
        cancelled
            .manager
            .run_start_with_hooks(
                &cancelled.project,
                task.id,
                task.rev,
                Arc::new(cancelled.sink.clone()),
                || Ok(()),
                || cancelled.manager.run_cancel().unwrap(),
            )
            .unwrap();
        assert_eq!(
            wait_outcome(&cancelled.manager).reason.as_deref(),
            Some("cancelled")
        );

        let closed = harness(Duration::from_secs(3), false);
        let task = closed
            .project
            .services()
            .unwrap()
            .tasks
            .get(&closed.task_id)
            .unwrap();
        closed
            .manager
            .run_start_with_hooks(
                &closed.project,
                task.id,
                task.rev,
                Arc::new(closed.sink.clone()),
                || Ok(()),
                || {
                    closed
                        .manager
                        .cancel_for_project_change("project closed")
                        .unwrap()
                },
            )
            .unwrap();
        assert_eq!(
            wait_outcome(&closed.manager).reason.as_deref(),
            Some("project closed")
        );
    }

    struct RunGetOnStartSink {
        manager: Arc<ManagerInner>,
        observed: Mutex<Option<RunRecord>>,
    }

    impl EventSink for RunGetOnStartSink {
        fn emit(&self, event: ChangeEvent) {
            let ChangeEvent::RunStarted { run_id, .. } = event else {
                return;
            };
            let manager = RunManager {
                inner: self.manager.clone(),
            };
            let record = manager.run_get().unwrap().unwrap();
            assert_eq!(record.run_id, run_id);
            *self.observed.lock().unwrap() = Some(record);
        }
    }

    #[test]
    fn run_started_sink_observes_the_active_run() {
        let h = harness(Duration::from_secs(3), false);
        let sink = Arc::new(RunGetOnStartSink {
            manager: h.manager.inner.clone(),
            observed: Mutex::new(None),
        });
        let task = h.project.services().unwrap().tasks.get(&h.task_id).unwrap();
        let run = h
            .manager
            .run_start(&h.project, task.id, task.rev, sink.clone())
            .unwrap();

        let observed = sink.observed.lock().unwrap().clone().unwrap();
        assert_eq!(observed.run_id, run.run_id);
        assert!(observed.ended_at.is_none());
        h.manager.run_cancel().unwrap();
        wait_inactive(&h.manager);
    }

    #[test]
    #[ignore = "requires uv and a working Python runtime"]
    fn utf8_task_title_survives_sdk_finish_through_uv() {
        let root = tempdir().unwrap();
        let data = tempdir().unwrap();
        let workflow_dir = root.path().join(".praide/workflows");
        fs::create_dir_all(&workflow_dir).unwrap();
        fs::write(
            workflow_dir.join(workflows::ENTRY_FILE),
            "# /// script\n# requires-python = \">=3.10\"\n# dependencies = []\n# ///\nimport praide\nctx = praide.run.context()\ntask = praide.tasks.get(ctx['taskId'])\npraide.run.finish('needs_review', summary=task['title'])\n",
        )
        .unwrap();
        let sink = RecordingSink::default();
        let project = ProjectState::default();
        project.open(root.path(), sink.clone()).unwrap();
        let title = "é日本";
        let task = project
            .services()
            .unwrap()
            .tasks
            .create(crate::types::task::TaskItem::new(title))
            .unwrap();
        let workflow =
            workflows::resolve_active_with_dirs(root.path(), Some(data.path()), None, None)
                .unwrap();
        workflows::trust(root.path(), &workflow.script_hash, Some(data.path())).unwrap();
        let manager = RunManager::with_options(
            Arc::new(SystemLauncher),
            Duration::from_secs(90),
            Some(data.path().to_path_buf()),
            PathBuf::from(env!("CARGO_MANIFEST_DIR")),
            None,
        );
        manager
            .run_start(&project, task.id, task.rev, Arc::new(sink))
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(120);
        let record = loop {
            if let Some(record) = manager.run_get().unwrap() {
                if record.outcome.is_some() {
                    break record;
                }
            }
            assert!(Instant::now() < deadline, "UTF-8 workflow did not finish");
            thread::sleep(Duration::from_millis(100));
        };
        let log = fs::read_to_string(
            root.path()
                .join(".praide/runs")
                .join(&record.run_id)
                .join("run.log"),
        )
        .unwrap_or_default();
        assert_eq!(
            record.summary.as_deref(),
            Some(title),
            "run record: {record:?}; log: {log}"
        );
    }

    #[test]
    #[ignore = "requires uv and a working Python runtime"]
    fn real_main_workflow_runs_through_uv_and_the_sdk() {
        let root = tempdir().unwrap();
        let data = tempdir().unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let replies = [
                r#"{"files":[]}"#,
                r#"{"action":"edit","summary":"Update integration","edits":[{"op":"write","path":"result.txt","content":"prepared"}]}"#,
            ];
            let mut requests = Vec::new();
            for reply in replies {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut request = Vec::new();
                let mut byte = [0; 1];
                while !request.ends_with(b"\r\n\r\n") {
                    stream.read_exact(&mut byte).unwrap();
                    request.push(byte[0]);
                }
                let headers = String::from_utf8_lossy(&request).to_ascii_lowercase();
                let content_length = headers
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length:"))
                    .and_then(|value| value.trim().parse::<usize>().ok())
                    .unwrap();
                let mut body = vec![0; content_length];
                stream.read_exact(&mut body).unwrap();
                request.extend(body);
                let response_body = serde_json::json!({
                    "choices": [{
                        "message": { "content": reply },
                        "finish_reason": "stop"
                    }],
                    "usage": { "prompt_tokens": 32, "completion_tokens": 16 }
                })
                .to_string();
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    response_body.len(),
                    response_body
                )
                .unwrap();
                requests.push(String::from_utf8_lossy(&request).into_owned());
            }
            requests
        });
        let project_sink = RecordingSink::default();
        let projects = ProjectState::default();
        projects.open(root.path(), project_sink.clone()).unwrap();
        let task = projects
            .services()
            .unwrap()
            .tasks
            .create(crate::types::task::TaskItem::new("integration"))
            .unwrap();
        let manager = RunManager::with_options(
            Arc::new(SystemLauncher),
            Duration::from_secs(90),
            Some(data.path().to_path_buf()),
            PathBuf::from(env!("CARGO_MANIFEST_DIR")),
            None,
        );
        manager
            .run_start_with_registry(
                &projects,
                task.id.clone(),
                task.rev,
                Arc::new(Registry {
                    models: vec![crate::services::models::ModelEntry {
                        id: "fake".into(),
                        model_type: "api".into(),
                        context_limit: Some(4096),
                        provider: Some("custom".into()),
                        base_url: Some(format!("http://{address}")),
                        model_name: Some("fake-model".into()),
                        api_key_ref: None,
                    }],
                    default_model: Some("fake".into()),
                }),
                Arc::new(project_sink),
            )
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(120);
        let record = loop {
            if let Some(record) = manager.run_get().unwrap() {
                if record.outcome.is_some() {
                    break record;
                }
            }
            assert!(Instant::now() < deadline, "real uv workflow did not finish");
            thread::sleep(Duration::from_millis(100));
        };
        assert_eq!(record.outcome, Some(RunOutcome::NeedsReview));
        assert_eq!(
            record.summary.as_deref(),
            Some("1 patches proposed for 0 steps")
        );
        let requests = server.join().unwrap();
        assert_eq!(requests.len(), 2);
        assert!(requests
            .iter()
            .all(|request| request.starts_with("POST /chat/completions")));
    }

    #[test]
    #[ignore = "requires uv and a working Python runtime"]
    fn blank_template_runs_through_uv_and_all_templates_compile() {
        let root = tempdir().unwrap();
        let data = tempdir().unwrap();
        let compile_cache = tempdir().unwrap();
        let projects = ProjectState::default();
        projects.open(root.path(), NoopSink).unwrap();
        let task = projects
            .services()
            .unwrap()
            .tasks
            .create(crate::types::task::TaskItem::new(
                "blank template integration",
            ))
            .unwrap();
        let manager = RunManager::with_options(
            Arc::new(SystemLauncher),
            Duration::from_secs(90),
            Some(data.path().to_path_buf()),
            PathBuf::from(env!("CARGO_MANIFEST_DIR")),
            None,
        );
        let created = manager
            .workflow_create(&projects, "project", "blank")
            .unwrap();
        assert_eq!(created.entry, ".praide/workflows/main.py");
        let trust = manager.workspace_trust_status(&projects).unwrap();
        manager
            .workspace_trust(&projects, &trust.folder_hash)
            .unwrap();
        manager
            .run_start(&projects, task.id, task.rev, Arc::new(NoopSink))
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(120);
        let record = loop {
            if let Some(record) = manager.run_get().unwrap() {
                if record.outcome.is_some() {
                    break record;
                }
            }
            assert!(Instant::now() < deadline, "blank workflow did not finish");
            thread::sleep(Duration::from_millis(100));
        };
        assert_eq!(record.outcome, Some(RunOutcome::NeedsReview));
        assert!(record
            .summary
            .unwrap()
            .contains("blank template integration"));

        let sdk_path = sdk_dir(true, Path::new(env!("CARGO_MANIFEST_DIR")), None).unwrap();
        let templates = manager.workflow_templates().unwrap();
        let compile = Command::new("python")
            .arg("-m")
            .arg("py_compile")
            .args(templates.iter().map(|template| {
                sdk_path
                    .join("templates")
                    .join(format!("{}.py", template.id))
            }))
            .env("PYTHONPYCACHEPREFIX", compile_cache.path())
            .status()
            .expect("python must be available to compile templates");
        assert!(compile.success(), "python -m py_compile failed");
    }

    #[test]
    fn sdk_dir_selects_development_and_resource_locations() {
        let manifest = Path::new("repo/src-tauri");
        assert_eq!(
            sdk_dir(true, manifest, None).unwrap(),
            manifest.join("../sdk/python")
        );
        assert_eq!(
            sdk_dir(false, manifest, Some(Path::new("resources"))).unwrap(),
            Path::new("resources/sdk/python")
        );
        assert_eq!(
            sdk_dir(true, manifest, Some(Path::new("test-resources"))).unwrap(),
            Path::new("test-resources/sdk/python")
        );
        assert!(sdk_dir(false, manifest, None).is_none());
    }

    #[test]
    #[ignore = "requires uv and a working Python runtime"]
    fn cancelling_workflow_kills_its_python_process() {
        let root = tempdir().unwrap();
        let data = tempdir().unwrap();
        let workflow_dir = root.path().join(".praide/workflows");
        fs::create_dir_all(&workflow_dir).unwrap();
        let script = workflow_dir.join(workflows::ENTRY_FILE);
        fs::write(
            &script,
            "# /// script\n# requires-python = \">=3.10\"\n# dependencies = []\n# ///\nimport praide\nimport os, time\nprint(os.getpid(), flush=True)\ntime.sleep(120)\n",
        )
        .unwrap();
        let sink = RecordingSink::default();
        let project = ProjectState::default();
        project.open(root.path(), sink.clone()).unwrap();
        let task = project
            .services()
            .unwrap()
            .tasks
            .create(crate::types::task::TaskItem::new("sleeping integration"))
            .unwrap();
        let workflow =
            workflows::resolve_active_with_dirs(root.path(), Some(data.path()), None, None)
                .unwrap();
        workflows::trust(root.path(), &workflow.script_hash, Some(data.path())).unwrap();
        let manager = RunManager::with_options(
            Arc::new(SystemLauncher),
            Duration::from_secs(180),
            Some(data.path().to_path_buf()),
            PathBuf::from(env!("CARGO_MANIFEST_DIR")),
            None,
        );
        let run = manager
            .run_start(&project, task.id, task.rev, Arc::new(sink))
            .unwrap();
        let log_path = root
            .path()
            .join(".praide/runs")
            .join(&run.run_id)
            .join("run.log");
        let deadline = Instant::now() + Duration::from_secs(30);
        let pid = loop {
            if let Ok(log) = fs::read_to_string(&log_path) {
                if let Some(pid) = log.lines().find_map(|line| line.trim().parse::<u32>().ok()) {
                    break pid;
                }
            }
            assert!(
                Instant::now() < deadline,
                "workflow did not print its PID; log={:?}, run={:?}",
                fs::read_to_string(&log_path),
                manager
                    .run_get()
                    .ok()
                    .flatten()
                    .map(|record| (record.outcome, record.reason))
            );
            thread::sleep(Duration::from_millis(100));
        };
        assert!(
            process_is_running(pid),
            "workflow exited before cancellation"
        );
        manager.run_cancel().unwrap();
        assert_eq!(wait_outcome(&manager).outcome, Some(RunOutcome::Failed));
        let deadline = Instant::now() + Duration::from_secs(10);
        while process_is_running(pid) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(50));
        }
        assert!(
            !process_is_running(pid),
            "workflow Python process survived cancel"
        );
    }

    #[cfg(windows)]
    fn process_is_running(pid: u32) -> bool {
        use windows_sys::Win32::{
            Foundation::{CloseHandle, STILL_ACTIVE},
            System::Threading::{
                GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
            },
        };
        unsafe {
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if process.is_null() {
                return false;
            }
            let mut exit_code = 0;
            let running = GetExitCodeProcess(process, &mut exit_code) != 0
                && exit_code == STILL_ACTIVE as u32;
            let _ = CloseHandle(process);
            running
        }
    }

    #[cfg(unix)]
    fn process_is_running(pid: u32) -> bool {
        if unsafe { libc::kill(pid as i32, 0) } == 0 {
            return true;
        }
        io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
    }

    // ── Point-1 extra checks: non-ready stale rev, choice required, trust ───

    #[test]
    fn non_ready_task_with_stale_rev_returns_stale_rev_before_any_write() {
        // A needs_review task where the caller supplies an outdated rev.
        // The check must fire before any status reset or run-directory write.
        let h = harness(Duration::from_secs(3), false);
        start(&h).unwrap();
        finish_active(&h, 0); // task -> needs_review, rev advances

        let services = h.project.services().unwrap();
        // Edit the task so decide() would allow a start (task changed).
        let task = services.tasks.get(&h.task_id).unwrap();
        services
            .tasks
            .update(
                &h.task_id,
                crate::services::task_service::TaskPatch {
                    title: Some("stale rev test edit".into()),
                    ..Default::default()
                },
                task.rev,
            )
            .unwrap();
        let current = services.tasks.get(&h.task_id).unwrap();
        assert_eq!(current.status, TaskStatus::NeedsReview);

        let events_before = h.sink.events().len();
        let old_rev = current.rev - 1; // deliberately stale
        let err = h
            .manager
            .run_start_with_feedback(
                &h.project,
                h.task_id.clone(),
                old_rev,
                None,
                Arc::new(Registry::default()),
                Arc::new(h.sink.clone()),
            )
            .unwrap_err();

        assert_eq!(err.code, ServiceErrorCode::StaleRev);
        let after = services.tasks.get(&h.task_id).unwrap();
        assert_eq!(after.rev, current.rev, "stale-rev: rev must not advance");
        assert_eq!(
            after.status,
            TaskStatus::NeedsReview,
            "stale-rev: status must stay"
        );
        assert_eq!(h.sink.events().len(), events_before, "stale-rev: no events");
        assert!(!h._root.path().join(".praide/runs").join("extra").exists());
    }

    #[test]
    fn fresh_task_with_no_entry_and_no_choice_returns_choice_required_untouched() {
        // Fresh task (decide returns Start), but project has no-entry and
        // no remembered choice → WorkflowChoiceRequired, task untouched.
        // Build a harness whose project has a no-entry workflow folder.
        let root = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let workflow_dir = root.path().join(".praide/workflows");
        fs::create_dir_all(&workflow_dir).unwrap();
        // Write a helper but no main.py → no-entry status.
        fs::write(workflow_dir.join("helper.py"), b"# no entry").unwrap();
        let sink = RecordingSink::default();
        let project = Arc::new(ProjectState::default());
        project.open(root.path(), sink.clone()).unwrap();
        let task = project
            .services()
            .unwrap()
            .tasks
            .create(crate::types::task::TaskItem::new("choice-required task"))
            .unwrap();
        let fake = Arc::new(FakeState {
            exit_code: AtomicI32::new(-1),
            fail_spawn: AtomicBool::new(false),
            fail_locate: AtomicBool::new(false),
            script: Mutex::new(None),
        });
        let manager = RunManager::with_options(
            Arc::new(FakeLauncher { state: fake }),
            Duration::from_secs(3),
            Some(data.path().to_path_buf()),
            PathBuf::from(env!("CARGO_MANIFEST_DIR")),
            None,
        );

        let events_before = sink.events().len();
        let err = manager
            .run_start_with_feedback(
                &project,
                task.id.clone(),
                task.rev,
                None,
                Arc::new(Registry::default()),
                Arc::new(sink.clone()),
            )
            .unwrap_err();

        assert_eq!(err.code, ServiceErrorCode::WorkflowChoiceRequired);
        let after = project.services().unwrap().tasks.get(&task.id).unwrap();
        assert_eq!(after.rev, task.rev, "choice-required: rev must not change");
        assert_eq!(
            after.status, task.status,
            "choice-required: status must not change"
        );
        assert_eq!(
            sink.events().len(),
            events_before,
            "choice-required: no events"
        );
    }

    #[test]
    fn unchanged_task_with_no_workflow_choice_returns_validation_unchanged_untouched() {
        // A finished task with an applied patch and a matching task hash is
        // Validation("unchanged") before workflow resolution, so a no-entry
        // project with no remembered choice does not produce ChoiceRequired.
        let h = harness(Duration::from_secs(3), false);
        start(&h).unwrap();
        finish_active(&h, 0);

        let workflow_dir = h._root.path().join(".praide/workflows");
        fs::remove_file(workflow_dir.join(workflows::ENTRY_FILE)).unwrap();
        fs::write(workflow_dir.join("helper.py"), b"# no entry").unwrap();
        assert!(h.manager.workflow_status(&h.project).unwrap().needs_choice);

        let services = h.project.services().unwrap();
        let task = services.tasks.get(&h.task_id).unwrap();
        let plan = h.manager.run_plan(&h.project, &h.task_id).unwrap();
        let blocker = plan.run.blocker.as_ref().unwrap();
        assert_eq!(blocker.code, ServiceErrorCode::Validation);
        assert_eq!(blocker.reason, RunPlanBlockerReason::Unchanged);

        let events_before = h.sink.events().len();
        let err = h
            .manager
            .run_start_with_feedback(
                &h.project,
                h.task_id.clone(),
                task.rev,
                None,
                Arc::new(Registry::default()),
                Arc::new(h.sink.clone()),
            )
            .unwrap_err();
        assert_eq!(err.code, ServiceErrorCode::Validation);
        assert_eq!(
            err.message,
            "nothing changed since the last response: send feedback or edit the task"
        );
        let after = services.tasks.get(&h.task_id).unwrap();
        assert_eq!(after.rev, task.rev, "unchanged: rev must not change");
        assert_eq!(
            after.status, task.status,
            "unchanged: status must not change"
        );
        assert_eq!(h.sink.events().len(), events_before, "unchanged: no events");
    }

    #[test]
    fn pending_patch_with_untrusted_project_workflow_returns_patch_conflict_untouched() {
        // decide() runs before workflow resolution and trust, so a pending
        // patch returns PatchConflict even when the project workflow is
        // untrusted. This pins that precedence.
        let h = harness(Duration::from_secs(3), false);
        let run = start(&h).unwrap();
        let services = h.project.services().unwrap();
        let run_dir = h._root.path().join(".praide/runs").join(&run.run_id);
        files::propose_patch(
            &services,
            &run.run_id,
            &h.task_id,
            &run_dir,
            vec![files::PatchEdit::Write {
                path: "trust-test.txt".into(),
                content: "pending".into(),
            }],
            "pending-trust-test",
            None,
            &h.sink,
        )
        .unwrap();
        finish_active(&h, 0);

        // Revoke trust.
        let _ = fs::remove_file(h._data.path().join("workflow-trust.json"));

        let task = services.tasks.get(&h.task_id).unwrap();
        let plan = h.manager.run_plan(&h.project, &h.task_id).unwrap();
        let blocker = plan.run.blocker.as_ref().unwrap();
        assert_eq!(blocker.code, ServiceErrorCode::PatchConflict);
        assert_eq!(blocker.reason, RunPlanBlockerReason::PendingPatch);

        let events_before = h.sink.events().len();
        let err = h
            .manager
            .run_start_with_feedback(
                &h.project,
                h.task_id.clone(),
                task.rev,
                None,
                Arc::new(Registry::default()),
                Arc::new(h.sink.clone()),
            )
            .unwrap_err();

        assert_eq!(
            err.code,
            ServiceErrorCode::PatchConflict,
            "pending patch: decide fires before trust, so PatchConflict wins"
        );
        let after = services.tasks.get(&h.task_id).unwrap();
        assert_eq!(after.rev, task.rev, "trust/pending: rev must not change");
        assert_eq!(
            after.status, task.status,
            "trust/pending: status must not change"
        );
        assert_eq!(
            h.sink.events().len(),
            events_before,
            "trust/pending: no events"
        );
    }

    #[test]
    fn fresh_task_with_untrusted_project_workflow_returns_trust_required_untouched() {
        let h = harness(Duration::from_secs(3), false);
        let _ = fs::remove_file(h._data.path().join("workflow-trust.json"));
        let services = h.project.services().unwrap();
        let task = services.tasks.get(&h.task_id).unwrap();

        let plan = h.manager.run_plan(&h.project, &h.task_id).unwrap();
        assert_eq!(plan.run.kind, Some(RunPlanKind::Start));
        assert!(plan.run.blocker.is_none());

        let events_before = h.sink.events().len();
        let err = h
            .manager
            .run_start_with_feedback(
                &h.project,
                h.task_id.clone(),
                task.rev,
                None,
                Arc::new(Registry::default()),
                Arc::new(h.sink.clone()),
            )
            .unwrap_err();
        assert_eq!(err.code, ServiceErrorCode::TrustRequired);
        let after = services.tasks.get(&h.task_id).unwrap();
        assert_eq!(after.rev, task.rev, "untrusted: rev must not change");
        assert_eq!(
            after.status, task.status,
            "untrusted: status must not change"
        );
        assert_eq!(h.sink.events().len(), events_before, "untrusted: no events");
    }

    #[test]
    fn invalid_feedback_returns_validation_before_workflow_trust() {
        let h = harness(Duration::from_secs(3), false);
        start(&h).unwrap();
        finish_active(&h, 0);
        let _ = fs::remove_file(h._data.path().join("workflow-trust.json"));
        let services = h.project.services().unwrap();
        let task = services.tasks.get(&h.task_id).unwrap();

        let events_before = h.sink.events().len();
        let err = h
            .manager
            .run_start_with_feedback(
                &h.project,
                h.task_id.clone(),
                task.rev,
                Some(files::RunFeedback {
                    text: Some(String::new()),
                    attachments: None,
                }),
                Arc::new(Registry::default()),
                Arc::new(h.sink.clone()),
            )
            .unwrap_err();
        assert_eq!(
            err.code,
            ServiceErrorCode::Validation,
            "feedback validation fires before workflow trust"
        );
        assert_eq!(err.message, "Feedback must contain text or attachments");
        let after = services.tasks.get(&h.task_id).unwrap();
        assert_eq!(after.rev, task.rev, "feedback: rev must not change");
        assert_eq!(
            after.status, task.status,
            "feedback: status must not change"
        );
        assert_eq!(h.sink.events().len(), events_before, "feedback: no events");
    }

    #[test]
    fn active_run_on_another_task_returns_run_active_before_stale_rev() {
        let h = harness(Duration::from_secs(3), false);
        start(&h).unwrap();
        let services = h.project.services().unwrap();
        let other = services
            .tasks
            .create(crate::types::task::TaskItem::new("other task"))
            .unwrap();

        let plan = h.manager.run_plan(&h.project, &other.id).unwrap();
        let blocker = plan.run.blocker.as_ref().unwrap();
        assert_eq!(blocker.code, ServiceErrorCode::RunActive);
        assert_eq!(blocker.reason, RunPlanBlockerReason::Running);

        let events_before = h.sink.events().len();
        let err = h
            .manager
            .run_start_with_feedback(
                &h.project,
                other.id.clone(),
                other.rev.saturating_sub(1),
                None,
                Arc::new(Registry::default()),
                Arc::new(h.sink.clone()),
            )
            .unwrap_err();
        assert_eq!(
            err.code,
            ServiceErrorCode::RunActive,
            "the active-run reservation wins over a stale task revision"
        );
        let after = services.tasks.get(&other.id).unwrap();
        assert_eq!(after.rev, other.rev, "other task: rev must not change");
        assert_eq!(
            after.status, other.status,
            "other task: status must not change"
        );
        assert_eq!(
            h.sink.events().len(),
            events_before,
            "other task: no events"
        );
    }

    #[test]
    fn starting_run_on_another_task_returns_run_active_for_plan_and_start() {
        let h = harness(Duration::from_secs(3), false);
        let services = h.project.services().unwrap();
        let other = services
            .tasks
            .create(crate::types::task::TaskItem::new("other task"))
            .unwrap();
        let task = services.tasks.get(&h.task_id).unwrap();
        let observed = Arc::new(Mutex::new(None));

        let started = {
            let observed = observed.clone();
            h.manager.run_start_with_hooks(
                &h.project,
                h.task_id.clone(),
                task.rev,
                Arc::new(h.sink.clone()),
                || Ok(()),
                || {
                    let plan = h.manager.run_plan(&h.project, &other.id).unwrap();
                    let error = h
                        .manager
                        .run_start_with_feedback(
                            &h.project,
                            other.id.clone(),
                            other.rev.saturating_sub(1),
                            None,
                            Arc::new(Registry::default()),
                            Arc::new(h.sink.clone()),
                        )
                        .unwrap_err();
                    *observed.lock().unwrap() = Some((plan, error.code));
                },
            )
        };
        assert!(started.is_ok());

        let (plan, code) = observed.lock().unwrap().take().unwrap();
        let blocker = plan.run.blocker.as_ref().unwrap();
        assert_eq!(blocker.code, ServiceErrorCode::RunActive);
        assert_eq!(blocker.reason, RunPlanBlockerReason::Running);
        assert_eq!(code, ServiceErrorCode::RunActive);
        let after = services.tasks.get(&other.id).unwrap();
        assert_eq!(after.rev, other.rev, "other task: rev must not change");
        assert_eq!(
            after.status, other.status,
            "other task: status must not change"
        );
        finish_active(&h, 0);
    }

    fn write_task_record(h: &Harness, task: &crate::types::task::TaskItem) {
        let task_path = h
            ._root
            .path()
            .join(".praide/tasks")
            .join(format!("{}.json", task.id));
        fs::write(task_path, serde_json::to_vec_pretty(task).unwrap()).unwrap();
    }

    fn save_task_record(h: &Harness, task: &crate::types::task::TaskItem) {
        write_task_record(h, task);
        h.project.services().unwrap().tasks.load().unwrap();
    }

    #[test]
    fn blocked_task_with_incomplete_dependency_reports_dependency_before_task_status() {
        let h = harness(Duration::from_secs(3), false);
        let services = h.project.services().unwrap();
        let dependency = services
            .tasks
            .create(crate::types::task::TaskItem::new("incomplete dependency"))
            .unwrap();
        let mut task = services.tasks.get(&h.task_id).unwrap();
        task.status = TaskStatus::Blocked;
        task.depends_on = Some(dependency.id.clone());
        save_task_record(&h, &task);

        let task = services.tasks.get(&h.task_id).unwrap();
        let plan = h.manager.run_plan(&h.project, &h.task_id).unwrap();
        let blocker = plan.run.blocker.as_ref().unwrap();
        assert_eq!(blocker.code, ServiceErrorCode::InvalidTransition);
        assert_eq!(blocker.reason, RunPlanBlockerReason::Dependency);
        assert_eq!(
            blocker.message,
            "waiting for its dependency to be completed"
        );

        let events_before = h.sink.events().len();
        let error = start(&h).unwrap_err();
        assert_eq!(error.code, ServiceErrorCode::InvalidTransition);
        assert_eq!(error.message, "waiting for its dependency to be completed");
        let after = services.tasks.get(&h.task_id).unwrap();
        assert_eq!(after.rev, task.rev, "dependency: rev must not change");
        assert_eq!(
            after.status, task.status,
            "dependency: status must not change"
        );
        assert_eq!(
            h.sink.events().len(),
            events_before,
            "dependency: no events"
        );

        // taskStatus remains reachable only for a blocked task whose dependency
        // is already completed or absent (normal reconcile would set it ready).
        let mut task = task;
        task.depends_on = None;
        write_task_record(&h, &task);
        let plan = h.manager.run_plan(&h.project, &h.task_id).unwrap();
        let blocker = plan.run.blocker.as_ref().unwrap();
        assert_eq!(blocker.code, ServiceErrorCode::InvalidTransition);
        assert_eq!(blocker.reason, RunPlanBlockerReason::TaskStatus);
        assert_eq!(blocker.message, "Task is not startable");
        let error = start(&h).unwrap_err();
        assert_eq!(error.code, ServiceErrorCode::InvalidTransition);
        assert_eq!(error.message, "Task is not startable");
    }

    #[derive(Clone, Copy)]
    enum MatrixTaskState {
        Ready,
        NeedsReview,
        Completed,
        Failed,
        Blocked,
        Running,
        DependencyIncomplete,
    }

    #[derive(Clone, Copy)]
    enum MatrixPatchState {
        NoRun,
        Running,
        PendingNoJournal,
        PendingJournal,
        FailedNoJournal,
        FailedJournal,
        AppliedUnchanged,
        AppliedChanged,
        DiscardedUnchanged,
        DiscardedChanged,
    }

    fn setup_matrix_harness(task_state: MatrixTaskState, patch_state: MatrixPatchState) -> Harness {
        let h = harness(Duration::from_secs(3), false);
        let services = h.project.services().unwrap();
        let dep_id = if matches!(task_state, MatrixTaskState::DependencyIncomplete) {
            let dep = services
                .tasks
                .create(crate::types::task::TaskItem::new("incomplete dep"))
                .unwrap();
            Some(dep.id)
        } else {
            None
        };

        let mut run_id_opt = None;
        if !matches!(patch_state, MatrixPatchState::NoRun) {
            let run = start(&h).unwrap();
            let run_id = run.run_id.clone();
            let patch = patch_for(&h, &run);
            match patch_state {
                MatrixPatchState::NoRun => unreachable!(),
                MatrixPatchState::Running => {}
                MatrixPatchState::PendingNoJournal => {
                    finish_active(&h, 0);
                    let mut updated_patch =
                        files::patch_get(&services, &run_id, &patch.id).unwrap();
                    updated_patch.status = files::PatchStatus::Pending;
                    let patch_path = h
                        ._root
                        .path()
                        .join(".praide/runs")
                        .join(&run_id)
                        .join("patches/1.json");
                    fs::write(
                        patch_path,
                        serde_json::to_vec_pretty(&updated_patch).unwrap(),
                    )
                    .unwrap();
                }
                MatrixPatchState::PendingJournal => {
                    files::propose_patch(
                        &services,
                        &run_id,
                        &h.task_id,
                        &h._root.path().join(".praide/runs").join(&run_id),
                        vec![files::PatchEdit::Write {
                            path: "pending.txt".into(),
                            content: "proposed".into(),
                        }],
                        "pending",
                        None,
                        &h.sink,
                    )
                    .unwrap();
                    finish_active(&h, 0);
                }
                MatrixPatchState::FailedNoJournal => {
                    finish_active(&h, 1);
                }
                MatrixPatchState::FailedJournal => {
                    files::propose_patch(
                        &services,
                        &run_id,
                        &h.task_id,
                        &h._root.path().join(".praide/runs").join(&run_id),
                        vec![files::PatchEdit::Write {
                            path: "failed.txt".into(),
                            content: "proposed".into(),
                        }],
                        "failed",
                        None,
                        &h.sink,
                    )
                    .unwrap();
                    finish_active(&h, 1);
                }
                MatrixPatchState::AppliedUnchanged | MatrixPatchState::AppliedChanged => {
                    finish_active(&h, 0);
                }
                MatrixPatchState::DiscardedUnchanged | MatrixPatchState::DiscardedChanged => {
                    files::propose_patch(
                        &services,
                        &run_id,
                        &h.task_id,
                        &h._root.path().join(".praide/runs").join(&run_id),
                        vec![files::PatchEdit::Write {
                            path: "discarded.txt".into(),
                            content: "proposed".into(),
                        }],
                        "discard",
                        None,
                        &h.sink,
                    )
                    .unwrap();
                    finish_active(&h, 0);
                    files::patch_discard(&services, &run_id, &patch.id, false, &h.sink).unwrap();
                }
            }
            if matches!(
                patch_state,
                MatrixPatchState::AppliedChanged | MatrixPatchState::DiscardedChanged
            ) {
                let current = services.tasks.get(&h.task_id).unwrap();
                if current.status == TaskStatus::Running {
                    services
                        .tasks
                        .set_status(
                            &h.task_id,
                            TaskStatus::NeedsReview,
                            current.rev,
                            Actor::System,
                        )
                        .unwrap();
                }
                let current = services.tasks.get(&h.task_id).unwrap();
                if current.status != TaskStatus::Ready {
                    services
                        .tasks
                        .set_status(&h.task_id, TaskStatus::Ready, current.rev, Actor::Ui)
                        .unwrap();
                }
                let current = services.tasks.get(&h.task_id).unwrap();
                services
                    .tasks
                    .update(
                        &h.task_id,
                        crate::services::task_service::TaskPatch {
                            title: Some("edited title".into()),
                            ..Default::default()
                        },
                        current.rev,
                    )
                    .unwrap();
            }
            run_id_opt = Some(run_id);
        }

        // Put task into the target status directly if needed, without disturbing active run when patch_state == Running.
        let _ = run_id_opt;
        if !matches!(patch_state, MatrixPatchState::Running) {
            let mut task = services.tasks.get(&h.task_id).unwrap();
            task.status = match task_state {
                MatrixTaskState::Ready | MatrixTaskState::DependencyIncomplete => TaskStatus::Ready,
                MatrixTaskState::NeedsReview => TaskStatus::NeedsReview,
                MatrixTaskState::Completed => TaskStatus::Completed,
                MatrixTaskState::Failed => TaskStatus::Failed,
                MatrixTaskState::Blocked => TaskStatus::Blocked,
                MatrixTaskState::Running => TaskStatus::Running,
            };
            if let Some(ref dep) = dep_id {
                task.depends_on = Some(dep.clone());
            }
            let task_path = h
                ._root
                .path()
                .join(".praide/tasks")
                .join(format!("{}.json", h.task_id));
            fs::write(task_path, serde_json::to_vec_pretty(&task).unwrap()).unwrap();
            services.tasks.load().unwrap();
        } else {
            // When patch_state == Running, an active run is running for h.task_id.
            // Update task status in-place on disk if testing other task statuses alongside active run.
            if !matches!(task_state, MatrixTaskState::Running) {
                let mut task = services.tasks.get(&h.task_id).unwrap();
                task.status = match task_state {
                    MatrixTaskState::Ready | MatrixTaskState::DependencyIncomplete => {
                        TaskStatus::Ready
                    }
                    MatrixTaskState::NeedsReview => TaskStatus::NeedsReview,
                    MatrixTaskState::Completed => TaskStatus::Completed,
                    MatrixTaskState::Failed => TaskStatus::Failed,
                    MatrixTaskState::Blocked => TaskStatus::Blocked,
                    MatrixTaskState::Running => TaskStatus::Running,
                };
                if let Some(ref dep) = dep_id {
                    task.depends_on = Some(dep.clone());
                }
                let task_path = h
                    ._root
                    .path()
                    .join(".praide/tasks")
                    .join(format!("{}.json", h.task_id));
                fs::write(task_path, serde_json::to_vec_pretty(&task).unwrap()).unwrap();
                services.tasks.load().unwrap();
            }
        }
        h
    }

    #[test]
    fn run_plan_consistency_matrix_matches_run_start_for_every_status_and_patch_state() {
        let task_states = [
            MatrixTaskState::Ready,
            MatrixTaskState::NeedsReview,
            MatrixTaskState::Completed,
            MatrixTaskState::Failed,
            MatrixTaskState::Blocked,
            MatrixTaskState::Running,
            MatrixTaskState::DependencyIncomplete,
        ];
        let patch_states = [
            MatrixPatchState::NoRun,
            MatrixPatchState::Running,
            MatrixPatchState::PendingNoJournal,
            MatrixPatchState::PendingJournal,
            MatrixPatchState::FailedNoJournal,
            MatrixPatchState::FailedJournal,
            MatrixPatchState::AppliedUnchanged,
            MatrixPatchState::AppliedChanged,
            MatrixPatchState::DiscardedUnchanged,
            MatrixPatchState::DiscardedChanged,
        ];

        for task_state in task_states {
            for patch_state in patch_states {
                let h_run = setup_matrix_harness(task_state, patch_state);
                let plan = h_run
                    .manager
                    .run_plan(&h_run.project, &h_run.task_id)
                    .unwrap();
                let before_task = h_run
                    .project
                    .services()
                    .unwrap()
                    .tasks
                    .get(&h_run.task_id)
                    .unwrap();
                let before_events = h_run.sink.events().len();
                let run_res = start(&h_run);
                match (&plan.run.allowed, &run_res) {
                    (true, Ok(record)) => {
                        assert!(plan.run.kind.is_some());
                        assert!(plan.run.blocker.is_none());
                        let _ = record;
                        finish_active(&h_run, 0);
                    }
                    (false, Err(err)) => {
                        let blocker = plan.run.blocker.as_ref().unwrap();
                        assert_eq!(blocker.code, err.code);
                        let after_task = h_run
                            .project
                            .services()
                            .unwrap()
                            .tasks
                            .get(&h_run.task_id)
                            .unwrap();
                        assert_eq!(after_task.rev, before_task.rev);
                        assert_eq!(after_task.status, before_task.status);
                        assert_eq!(h_run.sink.events().len(), before_events);
                    }
                    (allowed, res) => panic!(
                        "mismatch for run (allowed={allowed}, res={:?})",
                        res.as_ref().err()
                    ),
                }

                let h_fb = setup_matrix_harness(task_state, patch_state);
                let plan_fb = h_fb.manager.run_plan(&h_fb.project, &h_fb.task_id).unwrap();
                let before_task = h_fb
                    .project
                    .services()
                    .unwrap()
                    .tasks
                    .get(&h_fb.task_id)
                    .unwrap();
                let before_events = h_fb.sink.events().len();
                let fb_res = start_with_feedback(
                    &h_fb,
                    Some(files::RunFeedback {
                        text: Some("matrix feedback".into()),
                        attachments: None,
                    }),
                );
                match (&plan_fb.feedback.allowed, &fb_res) {
                    (true, Ok(_)) => {
                        assert!(plan_fb.feedback.blocker.is_none());
                        finish_active(&h_fb, 0);
                    }
                    (false, Err(err)) => {
                        let blocker = plan_fb.feedback.blocker.as_ref().unwrap();
                        assert_eq!(blocker.code, err.code);
                        let after_task = h_fb
                            .project
                            .services()
                            .unwrap()
                            .tasks
                            .get(&h_fb.task_id)
                            .unwrap();
                        assert_eq!(after_task.rev, before_task.rev);
                        assert_eq!(after_task.status, before_task.status);
                        assert_eq!(h_fb.sink.events().len(), before_events);
                    }
                    (allowed, res) => panic!(
                        "mismatch for feedback (allowed={allowed}, res={:?})",
                        res.as_ref().err()
                    ),
                }
            }
        }
    }

    #[test]
    fn run_start_resets_needs_review_completed_and_failed_in_one_call() {
        // needs_review -> ready -> running (task changed -> new patch)
        let h = harness(Duration::from_secs(3), false);
        let first = start(&h).unwrap();
        finish_active(&h, 0);
        let services = h.project.services().unwrap();
        let task = services.tasks.get(&h.task_id).unwrap();
        assert_eq!(task.status, TaskStatus::NeedsReview);
        let rev_before_edit = task.rev;
        let edited = services
            .tasks
            .update(
                &h.task_id,
                crate::services::task_service::TaskPatch {
                    title: Some("changed in needs_review".into()),
                    ..Default::default()
                },
                rev_before_edit,
            )
            .unwrap();
        let events_before = h.sink.events().len();
        h.fake.exit_code.store(-1, Ordering::SeqCst);
        let second = start(&h).unwrap();
        assert_eq!(second.run_id, first.run_id);
        let running = services.tasks.get(&h.task_id).unwrap();
        assert_eq!(running.status, TaskStatus::Running);
        assert_eq!(running.rev, edited.rev + 2);
        let new_events = &h.sink.events()[events_before..];
        assert!(new_events.iter().any(|e| matches!(
            e,
            ChangeEvent::TaskUpdated(t) if t.id == h.task_id && t.status == TaskStatus::Ready && t.rev == edited.rev + 1
        )));
        assert!(new_events.iter().any(|e| matches!(
            e,
            ChangeEvent::TaskUpdated(t) if t.id == h.task_id && t.status == TaskStatus::Running && t.rev == edited.rev + 2
        )));
        assert_eq!(
            files::patch_records(&services, &first.run_id)
                .unwrap()
                .len(),
            2
        );
        finish_active(&h, 0);

        // completed -> ready -> running (feedback -> new patch)
        let task = services.tasks.get(&h.task_id).unwrap();
        let completed = services
            .tasks
            .set_status(&h.task_id, TaskStatus::Completed, task.rev, Actor::Ui)
            .unwrap();
        h.fake.exit_code.store(-1, Ordering::SeqCst);
        let third = start_with_feedback(
            &h,
            Some(files::RunFeedback {
                text: Some("follow up from completed".into()),
                attachments: None,
            }),
        )
        .unwrap();
        assert_eq!(third.run_id, first.run_id);
        let running = services.tasks.get(&h.task_id).unwrap();
        assert_eq!(running.status, TaskStatus::Running);
        assert_eq!(running.rev, completed.rev + 2);
        assert_eq!(
            files::patch_records(&services, &first.run_id)
                .unwrap()
                .len(),
            3
        );
        finish_active(&h, 1);

        // failed -> ready -> running (reopens patch 3 in place)
        let failed = services.tasks.get(&h.task_id).unwrap();
        assert_eq!(failed.status, TaskStatus::Failed);
        h.fake.exit_code.store(-1, Ordering::SeqCst);
        let fourth = start(&h).unwrap();
        assert_eq!(fourth.run_id, first.run_id);
        let running = services.tasks.get(&h.task_id).unwrap();
        assert_eq!(running.status, TaskStatus::Running);
        assert_eq!(running.rev, failed.rev + 2);
        let patches = files::patch_records(&services, &first.run_id).unwrap();
        assert_eq!(patches.len(), 3);
        assert_eq!(patches[2].1.attempt, 2);
        finish_active(&h, 0);
    }

    #[test]
    fn run_plan_has_no_side_effects_and_validates_project_and_task() {
        let empty_project = ProjectState::default();
        let manager = RunManager::default();
        assert_eq!(
            manager.run_plan(&empty_project, "task-1").unwrap_err().code,
            ServiceErrorCode::NoProject
        );

        let h = harness(Duration::from_secs(3), false);
        assert_eq!(
            h.manager
                .run_plan(&h.project, "missing-task")
                .unwrap_err()
                .code,
            ServiceErrorCode::NotFound
        );

        let before_task = h.project.services().unwrap().tasks.get(&h.task_id).unwrap();
        let before_events = h.sink.events().len();
        let plan = h.manager.run_plan(&h.project, &h.task_id).unwrap();
        assert_eq!(plan.task_id, h.task_id);
        assert_eq!(plan.task_rev, before_task.rev);
        assert_eq!(plan.patch_count, 0);
        assert!(plan.last_patch.is_none());
        assert!(!plan.stale);
        assert_eq!(plan.run.kind, Some(RunPlanKind::Start));
        assert!(!plan.feedback.allowed);
        assert_eq!(
            plan.feedback.blocker.as_ref().unwrap().reason,
            RunPlanBlockerReason::NoRun
        );

        let after_task = h.project.services().unwrap().tasks.get(&h.task_id).unwrap();
        assert_eq!(after_task.rev, before_task.rev);
        assert_eq!(h.sink.events().len(), before_events);
        assert!(!h._root.path().join(".praide/runs").exists());
    }

    #[test]
    fn run_plan_stale_reflects_task_hash_changes() {
        let h = harness(Duration::from_secs(3), false);
        let run = start(&h).unwrap();
        finish_active(&h, 0);

        let plan_after_run = h.manager.run_plan(&h.project, &h.task_id).unwrap();
        assert!(!plan_after_run.stale);

        // Status-only change does not make output stale
        let services = h.project.services().unwrap();
        let task = services.tasks.get(&h.task_id).unwrap();
        let ready = services
            .tasks
            .set_status(&h.task_id, TaskStatus::Ready, task.rev, Actor::Ui)
            .unwrap();
        let plan_after_status = h.manager.run_plan(&h.project, &h.task_id).unwrap();
        assert!(!plan_after_status.stale);

        // Title edit makes output stale
        services
            .tasks
            .update(
                &h.task_id,
                crate::services::task_service::TaskPatch {
                    title: Some("new title".into()),
                    ..Default::default()
                },
                ready.rev,
            )
            .unwrap();
        let plan_after_edit = h.manager.run_plan(&h.project, &h.task_id).unwrap();
        assert!(plan_after_edit.stale);
        assert_eq!(plan_after_edit.run.kind, Some(RunPlanKind::TaskChanged));

        // Legacy patch without input is not stale
        remove_patch_input(&h, &run, 1);
        let plan_legacy = h.manager.run_plan(&h.project, &h.task_id).unwrap();
        assert!(!plan_legacy.stale);
    }

    // ── Point-6: uv lookup is a PATH scan, not a process probe ───────────────

    #[test]
    fn uv_resolution_finds_an_executable_on_path() {
        let directory = tempdir().unwrap();
        #[cfg(windows)]
        let executable = directory.path().join("uv.exe");
        #[cfg(not(windows))]
        let executable = directory.path().join("uv");
        fs::write(&executable, b"").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).unwrap();
        }

        let found = resolve_in_path_with(
            "uv",
            Some(directory.path().as_os_str()),
            Some(OsStr::new(".EXE")),
        )
        .unwrap();
        assert_eq!(
            fs::canonicalize(found).unwrap(),
            fs::canonicalize(executable).unwrap()
        );
    }

    #[test]
    fn uv_resolution_reports_a_missing_executable() {
        let directory = tempdir().unwrap();
        let error = resolve_in_path_with(
            "uv",
            Some(directory.path().as_os_str()),
            Some(OsStr::new(".EXE")),
        )
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn spawn_command_uses_the_located_uv_path() {
        let uv = PathBuf::from("located-bin/uv");
        let config = LaunchConfig {
            script: PathBuf::from("main.py"),
            root: PathBuf::from("project"),
            sdk_dir: PathBuf::from("sdk/python"),
            run_id: "run-test".into(),
        };
        let command = uv_command(&uv, &config);
        assert_eq!(command.get_program(), uv.as_os_str());
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            [
                OsStr::new("run"),
                OsStr::new("--script"),
                OsStr::new("main.py")
            ]
        );
        assert_eq!(command.get_current_dir(), Some(Path::new("project")));
    }

    fn placeholder_ids(
        value: serde_json::Value,
        task_id: &str,
        patch_id: Option<&str>,
    ) -> serde_json::Value {
        match value {
            serde_json::Value::String(text) => {
                let text = text.replace(task_id, "<task>");
                let text = match patch_id {
                    Some(patch_id) => text.replace(patch_id, "<patch>"),
                    None => text,
                };
                serde_json::Value::String(text)
            }
            serde_json::Value::Array(items) => serde_json::Value::Array(
                items
                    .into_iter()
                    .map(|item| placeholder_ids(item, task_id, patch_id))
                    .collect(),
            ),
            serde_json::Value::Object(entries) => serde_json::Value::Object(
                entries
                    .into_iter()
                    .map(|(key, item)| (key, placeholder_ids(item, task_id, patch_id)))
                    .collect(),
            ),
            other => other,
        }
    }

    fn normalized_plan(plan: RunPlan) -> serde_json::Value {
        let task_id = plan.task_id.clone();
        let patch_id = plan.last_patch.as_ref().map(|patch| patch.id.clone());
        placeholder_ids(
            serde_json::to_value(plan).unwrap(),
            &task_id,
            patch_id.as_deref(),
        )
    }

    #[test]
    fn run_plan_json_shapes_five_scenarios() {
        // Scenario 1: no run.
        let h = harness(Duration::from_secs(3), false);
        assert_eq!(
            normalized_plan(h.manager.run_plan(&h.project, &h.task_id).unwrap()),
            serde_json::json!({
                "taskId": "<task>",
                "taskRev": 1,
                "patchCount": 0,
                "stale": false,
                "run": { "allowed": true, "kind": "start" },
                "feedback": {
                    "allowed": false,
                    "blocker": {
                        "code": "Validation",
                        "reason": "noRun",
                        "message": "Feedback requires an existing run"
                    }
                }
            })
        );

        // Scenario 2: last patch applied and task unchanged.
        let h = harness(Duration::from_secs(3), false);
        start(&h).unwrap();
        finish_active(&h, 0);
        assert_eq!(
            normalized_plan(h.manager.run_plan(&h.project, &h.task_id).unwrap()),
            serde_json::json!({
                "taskId": "<task>",
                "taskRev": 3,
                "patchCount": 1,
                "lastPatch": {
                    "id": "<patch>",
                    "index": 1,
                    "status": "applied",
                    "attempt": 1,
                    "journaled": false
                },
                "stale": false,
                "run": {
                    "allowed": false,
                    "blocker": {
                        "code": "Validation",
                        "reason": "unchanged",
                        "message": "nothing changed since the last response: send feedback or edit the task"
                    }
                },
                "feedback": { "allowed": true }
            })
        );

        // Scenario 3: last patch applied and task changed (stale=true).
        let h = harness(Duration::from_secs(3), false);
        start(&h).unwrap();
        finish_active(&h, 0);
        let services = h.project.services().unwrap();
        let task = services.tasks.get(&h.task_id).unwrap();
        let task = if task.status != TaskStatus::Ready {
            services
                .tasks
                .set_status(&h.task_id, TaskStatus::Ready, task.rev, Actor::Ui)
                .unwrap()
        } else {
            task
        };
        services
            .tasks
            .update(
                &h.task_id,
                crate::services::task_service::TaskPatch {
                    title: Some("changed title for stale check".into()),
                    ..Default::default()
                },
                task.rev,
            )
            .unwrap();
        assert_eq!(
            normalized_plan(h.manager.run_plan(&h.project, &h.task_id).unwrap()),
            serde_json::json!({
                "taskId": "<task>",
                "taskRev": 5,
                "patchCount": 1,
                "lastPatch": {
                    "id": "<patch>",
                    "index": 1,
                    "status": "applied",
                    "attempt": 1,
                    "journaled": false
                },
                "stale": true,
                "run": { "allowed": true, "kind": "taskChanged" },
                "feedback": { "allowed": true }
            })
        );

        // Scenario 4: last patch failed with a journal.
        let h = harness(Duration::from_secs(3), false);
        let run = start(&h).unwrap();
        let services = h.project.services().unwrap();
        let run_dir = h._root.path().join(".praide/runs").join(&run.run_id);
        files::propose_patch(
            &services,
            &run.run_id,
            &h.task_id,
            &run_dir,
            vec![files::PatchEdit::Write {
                path: "foo.txt".into(),
                content: "journal scenario".into(),
            }],
            "journal-patch",
            None,
            &h.sink,
        )
        .unwrap();
        finish_active(&h, 1);
        assert_eq!(
            normalized_plan(h.manager.run_plan(&h.project, &h.task_id).unwrap()),
            serde_json::json!({
                "taskId": "<task>",
                "taskRev": 3,
                "patchCount": 1,
                "lastPatch": {
                    "id": "<patch>",
                    "index": 1,
                    "status": "failed",
                    "attempt": 1,
                    "journaled": true
                },
                "stale": false,
                "run": { "allowed": true, "kind": "resume" },
                "feedback": {
                    "allowed": false,
                    "blocker": {
                        "code": "PatchConflict",
                        "reason": "journaledFailure",
                        "message": "Failed patch <patch> has a journal; keep or discard it before sending feedback"
                    }
                }
            })
        );

        // Scenario 5: incomplete dependency.
        let h = harness(Duration::from_secs(3), false);
        let services = h.project.services().unwrap();
        let dependency = services
            .tasks
            .create(crate::types::task::TaskItem::new("incomplete dep"))
            .unwrap();
        let mut task = services.tasks.get(&h.task_id).unwrap();
        task.depends_on = Some(dependency.id.clone());
        save_task_record(&h, &task);
        assert_eq!(
            normalized_plan(h.manager.run_plan(&h.project, &h.task_id).unwrap()),
            serde_json::json!({
                "taskId": "<task>",
                "taskRev": 2,
                "patchCount": 0,
                "stale": false,
                "run": {
                    "allowed": false,
                    "blocker": {
                        "code": "InvalidTransition",
                        "reason": "dependency",
                        "message": "waiting for its dependency to be completed"
                    }
                },
                "feedback": {
                    "allowed": false,
                    "blocker": {
                        "code": "InvalidTransition",
                        "reason": "dependency",
                        "message": "waiting for its dependency to be completed"
                    }
                }
            })
        );
    }
}

fn finalize_after_guard(inner: &ManagerInner, control: &Arc<RunControl>, exit_code: i32) {
    finalize_after_guard_with_hook(inner, control, exit_code, || {});
}

fn finalize_task_status(
    project: &ProjectServices,
    task_id: &str,
    status: crate::types::task::TaskStatus,
    actor: Actor,
    mut before_set: impl FnMut(),
) -> Result<Option<crate::types::task::TaskStatus>, ServiceError> {
    let mut task = project.tasks.get(task_id)?;
    if task.status != crate::types::task::TaskStatus::Running {
        return Ok(Some(task.status));
    }

    for attempt in 0..=1 {
        before_set();
        match project.tasks.set_status(task_id, status, task.rev, actor) {
            Ok(_) => return Ok(None),
            Err(error) if error.code == ServiceErrorCode::StaleRev && attempt == 0 => {
                task = project.tasks.get(task_id)?;
                if task.status != crate::types::task::TaskStatus::Running {
                    return Ok(Some(task.status));
                }
            }
            Err(error) => return Err(error),
        }
    }
    unreachable!("both status update attempts must return or fail")
}

fn finalize_after_guard_with_hook(
    inner: &ManagerInner,
    control: &Arc<RunControl>,
    exit_code: i32,
    before_status_set: impl FnMut(),
) {
    let stop_reason = control
        .stop_reason
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .clone();
    let finish = control
        .finish
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .clone();
    let (outcome, reason, summary) = if let Some(reason) = stop_reason {
        (
            RunOutcome::Failed,
            Some(reason),
            finish.and_then(|value| value.summary),
        )
    } else if let Some(finish) = finish {
        (finish.outcome, finish.reason, finish.summary)
    } else if exit_code == 0 {
        (RunOutcome::NeedsReview, None, None)
    } else {
        (
            RunOutcome::Failed,
            Some(format!("exit code {exit_code}")),
            None,
        )
    };
    let task_id = control
        .record
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .task_id
        .clone();
    if let Some(task_id) = task_id.as_deref() {
        fail_running_subtasks(control, task_id);
    }
    close_open_steps(control);
    let status = match outcome {
        RunOutcome::NeedsReview => crate::types::task::TaskStatus::NeedsReview,
        RunOutcome::Failed => crate::types::task::TaskStatus::Failed,
    };
    let actor = match outcome {
        RunOutcome::NeedsReview => Actor::Script,
        RunOutcome::Failed => Actor::System,
    };
    let mut reason = reason;
    if let Some(task_id) = task_id.as_deref() {
        match finalize_task_status(&control.project, task_id, status, actor, before_status_set) {
            Ok(Some(status)) => tauri_plugin_log::log::warn!(
                "Task {task_id} is {status:?}; run finalization will not overwrite it"
            ),
            Ok(None) => {}
            Err(error) => {
                let message = format!("could not update task: {error}");
                tauri_plugin_log::log::error!("Could not finalize run task {task_id}: {error}");
                reason = Some(message);
            }
        }
    }
    let record = {
        let mut record = control
            .record
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        record.ended_at = Some(now_ms());
        record.outcome = Some(outcome);
        record.reason = reason.clone();
        record.summary = summary;
        if let Err(error) = write_run_record(&control.run_directory, &record) {
            tauri_plugin_log::log::error!("Could not update run metadata: {error}");
        }
        record.clone()
    };
    if let Err(error) = files::finish_running_patch(
        &control.project,
        &record.run_id,
        outcome,
        record.reason.clone(),
        record.summary.clone(),
        control.sink.as_ref(),
    ) {
        tauri_plugin_log::log::error!(
            "Could not finalize patch for run {}: {error}",
            record.run_id
        );
    }
    {
        let mut state = inner
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        state.last = Some(record.clone());
        if state
            .active
            .as_ref()
            .is_some_and(|active| Arc::ptr_eq(active, control))
        {
            state.active = None;
        }
    }
    control.sink.emit(ChangeEvent::RunFinished {
        run_id: record.run_id.clone(),
        task_id: record.task_id.clone(),
        outcome,
        reason: record.reason.clone(),
    });
}

fn fail_running_subtasks(control: &RunControl, task_id: &str) {
    let task = match control.project.tasks.get(task_id) {
        Ok(task) => task,
        Err(error) => {
            tauri_plugin_log::log::error!("Could not inspect subtasks for run {task_id}: {error}");
            return;
        }
    };
    for subtask in task
        .sub_tasks
        .unwrap_or_default()
        .into_iter()
        .filter(|subtask| subtask.status == crate::types::task::TaskStatus::Running)
    {
        if let Err(error) = control.project.tasks.set_subtask_status(
            task_id,
            &subtask.id,
            crate::types::task::TaskStatus::Failed,
            Actor::System,
        ) {
            tauri_plugin_log::log::error!(
                "Could not fail running subtask {} for run {task_id}: {error}",
                subtask.id
            );
        }
    }
}

fn close_open_steps(control: &RunControl) {
    let mut events = Vec::new();
    {
        let mut record = control
            .record
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        for index in 0..record.steps.len() {
            if record.steps[index].ended_at.is_some() {
                continue;
            }
            let subtask_id = record.steps[index].subtask_id.clone();
            record.steps[index].ended_at = Some(now_ms());
            record.steps[index].outcome = Some(RunOutcome::Failed);
            record.steps[index].reason = Some("step not finished".into());
            if let Err(error) = write_run_record(&control.run_directory, &record) {
                tauri_plugin_log::log::error!("Could not persist failed run step: {error}");
            }
            if let Err(error) = files::close_running_patch_step(
                &control.project,
                &record.run_id,
                &subtask_id,
                "step not finished",
                control.sink.as_ref(),
            ) {
                tauri_plugin_log::log::error!("Could not close failed patch step: {error}");
            }
            if let Some(task_id) = record.task_id.clone() {
                events.push(ChangeEvent::RunStep {
                    run_id: record.run_id.clone(),
                    task_id,
                    subtask_id,
                    status: crate::types::task::TaskStatus::Failed,
                    summary: record.steps[index].summary.clone(),
                    reason: Some("step not finished".into()),
                });
            }
        }
    }
    for event in events {
        control.sink.emit(event);
    }
}
