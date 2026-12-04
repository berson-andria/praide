use super::{
    note_service::NoteService,
    project_lock::{self, LockError, LockInfo, ProjectLock},
    proposal_service::ProposalService,
    runs::recover_interrupted_runs,
    service_error::{Actor, ChangeEvent, EventSink, ServiceError, ServiceErrorCode},
    task_service::TaskService,
};
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex, RwLock},
};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum ChangedRecord {
    Task(String),
    Note(String),
}

pub fn classify_changed_paths(root: &Path, paths: &[PathBuf]) -> Vec<ChangedRecord> {
    let mut out = std::collections::BTreeSet::new();
    for path in paths {
        let rel = if cfg!(windows) {
            let root_s = root
                .to_string_lossy()
                .replace('/', "\\")
                .trim_end_matches('\\')
                .to_owned();
            let path_s = path.to_string_lossy().replace('/', "\\");
            if !path_s
                .to_lowercase()
                .starts_with(&format!("{}\\", root_s.to_lowercase()))
            {
                continue;
            }
            PathBuf::from(&path_s[root_s.len() + 1..])
        } else {
            match path.strip_prefix(root) {
                Ok(p) => p.to_path_buf(),
                Err(_) => continue,
            }
        };
        let parts = rel
            .components()
            .map(|p| p.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        if parts.len() != 3
            || parts[0] != ".praide"
            || !matches!(parts[1].as_str(), "tasks" | "notes")
            || parts[2].starts_with('.')
            || !parts[2].ends_with(".json")
        {
            continue;
        }
        let id = &parts[2][..parts[2].len() - 5];
        if id.is_empty()
            || id.len() > 64
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            continue;
        }
        out.insert(if parts[1] == "tasks" {
            ChangedRecord::Task(id.to_owned())
        } else {
            ChangedRecord::Note(id.to_owned())
        });
    }
    out.into_iter().collect()
}

pub struct ProjectServices {
    pub root: PathBuf,
    pub tasks: Arc<TaskService>,
    pub notes: NoteService,
    pub proposals: ProposalService,
}
struct OpenProject {
    services: Arc<ProjectServices>,
    lock: ProjectLock,
    window_label: String,
}
pub struct ProjectState {
    open: RwLock<Option<OpenProject>>,
    locks_dir: RwLock<PathBuf>,
    switch: Mutex<()>,
}
impl Default for ProjectState {
    fn default() -> Self {
        Self {
            open: RwLock::new(None),
            locks_dir: RwLock::new(std::env::temp_dir().join("praide-locks")),
            switch: Mutex::new(()),
        }
    }
}
impl ProjectState {
    pub fn locks_dir(&self) -> Result<PathBuf, ServiceError> {
        self.locks_dir
            .read()
            .map(|path| path.clone())
            .map_err(|e| ServiceError::new(ServiceErrorCode::Io, e.to_string()))
    }

    pub fn held_key(&self) -> Option<String> {
        self.open
            .read()
            .ok()?
            .as_ref()
            .map(|opened| opened.lock.key().to_owned())
    }

    pub fn held_window_label(&self) -> Option<String> {
        self.open
            .read()
            .ok()?
            .as_ref()
            .map(|opened| opened.window_label.clone())
    }

    pub fn set_locks_dir(&self, path: PathBuf) -> Result<(), ServiceError> {
        *self
            .locks_dir
            .write()
            .map_err(|e| ServiceError::new(ServiceErrorCode::Io, e.to_string()))? = path;
        Ok(())
    }
    pub fn reload_changed(&self, batch_root: &Path, paths: &[PathBuf]) {
        self.reload_changed_with_retry(batch_root, paths, || {
            std::thread::sleep(std::time::Duration::from_millis(150));
        });
    }

    fn reload_changed_with_retry(
        &self,
        batch_root: &Path,
        paths: &[PathBuf],
        mut wait_before_retry: impl FnMut(),
    ) {
        let Ok(project) = self.services() else {
            return;
        };
        let same_root = if cfg!(windows) {
            project
                .root
                .to_string_lossy()
                .eq_ignore_ascii_case(&batch_root.to_string_lossy())
        } else {
            project.root == batch_root
        };
        if !same_root {
            return;
        }
        for change in classify_changed_paths(&project.root, paths) {
            let run = || -> Result<bool, ServiceError> {
                match &change {
                    ChangedRecord::Task(id) => project.tasks.reload_external(id),
                    ChangedRecord::Note(id) => project.notes.reload_external(id),
                }
            };
            let result = match run() {
                Err(first) if first.code == ServiceErrorCode::Corrupt => {
                    wait_before_retry();
                    match run() {
                        Err(second) if second.code == ServiceErrorCode::Corrupt => {
                            project.tasks.sink_project_reload();
                            Ok(true)
                        }
                        result => result,
                    }
                }
                result => result,
            };
            if let Ok(true) = result {
                let _ = project.tasks.reconcile();
            }
        }
    }
    pub fn open_with_run_guard_and_label(
        &self,
        path: impl AsRef<Path>,
        sink: impl EventSink + 'static,
        run_guard: Arc<dyn super::task_service::RunGuard>,
        window_label: &str,
        before_swap: impl FnOnce() -> Result<(), ServiceError>,
    ) -> Result<PathBuf, ServiceError> {
        let locks_dir = self
            .locks_dir
            .read()
            .map_err(|e| ServiceError::new(ServiceErrorCode::Io, e.to_string()))?
            .clone();
        self.open_internal_at(
            path,
            sink,
            Some(run_guard),
            &locks_dir,
            window_label,
            before_swap,
        )
    }
    pub fn open_with_run_guard(
        &self,
        path: impl AsRef<Path>,
        sink: impl EventSink + 'static,
        run_guard: Arc<dyn super::task_service::RunGuard>,
    ) -> Result<PathBuf, ServiceError> {
        self.open_internal(path, sink, Some(run_guard), || Ok(()))
    }
    fn open_internal(
        &self,
        path: impl AsRef<Path>,
        sink: impl EventSink + 'static,
        run_guard: Option<Arc<dyn super::task_service::RunGuard>>,
        before_swap: impl FnOnce() -> Result<(), ServiceError>,
    ) -> Result<PathBuf, ServiceError> {
        let locks_dir = self
            .locks_dir
            .read()
            .map_err(|e| ServiceError::new(ServiceErrorCode::Io, e.to_string()))?
            .clone();
        self.open_internal_at(path, sink, run_guard, &locks_dir, "", before_swap)
    }
    fn open_internal_at(
        &self,
        path: impl AsRef<Path>,
        sink: impl EventSink + 'static,
        run_guard: Option<Arc<dyn super::task_service::RunGuard>>,
        locks_dir: &Path,
        window_label: &str,
        before_swap: impl FnOnce() -> Result<(), ServiceError>,
    ) -> Result<PathBuf, ServiceError> {
        let path = path.as_ref();
        if !path.is_dir() {
            return Err(ServiceError::validation(
                "Project path must be an existing directory",
            ));
        }
        let canonical = path
            .canonicalize()
            .map_err(|e| ServiceError::validation(e.to_string()))?;
        let root = PathBuf::from(strip_windows_verbatim_prefix(&canonical.to_string_lossy()));
        let canonical_string = root.to_string_lossy().into_owned();
        let key = project_lock::path_key(&canonical_string);
        let _switch = self
            .switch
            .lock()
            .map_err(|e| ServiceError::new(ServiceErrorCode::Io, e.to_string()))?;
        let same_project_before_swap = self
            .open
            .read()
            .map_err(|e| ServiceError::new(ServiceErrorCode::Io, e.to_string()))?
            .as_ref()
            .is_some_and(|opened| opened.lock.key() == key);
        let new_lock = if same_project_before_swap {
            // Keep this process's existing OS handle; a second handle would self-conflict.
            None
        } else {
            Some(
                project_lock::acquire(
                    locks_dir,
                    &canonical_string,
                    &LockInfo {
                        pid: std::process::id(),
                        window_label: window_label.to_owned(),
                        path: canonical_string.clone(),
                        schema_version: 1,
                    },
                )
                .map_err(|error| match error {
                    LockError::AlreadyHeld => ServiceError::new(
                        ServiceErrorCode::AlreadyOpen,
                        "Project is already open in another process",
                    ),
                    LockError::Io(error) => {
                        ServiceError::new(ServiceErrorCode::Io, error.to_string())
                    }
                })?,
            )
        };
        let lock = Arc::new(Mutex::new(()));
        let sink: Arc<dyn EventSink> = Arc::new(sink);
        let mut task_service = TaskService::new(&root, lock.clone(), SharedSink(sink.clone()));
        if let Some(guard) = run_guard {
            task_service = task_service.with_run_guard(guard);
        }
        let tasks = Arc::new(task_service);
        let notes = NoteService::new(&root, lock.clone(), SharedSink(sink.clone()));
        let proposals = ProposalService::new(&root, tasks.clone(), lock, SharedSink(sink.clone()));
        let shared = Arc::new(ProjectServices {
            root: root.clone(),
            tasks,
            notes,
            proposals,
        });

        // Run user-supplied work without holding `open`; callbacks may read the
        // current project's services while the switch mutex prevents mutations.
        // If it fails, `new_lock` drops and the existing project remains intact.
        before_swap()?;

        // Poison recovery makes taking this guard non-fallible after before_swap.
        let mut current = self
            .open
            .write()
            .unwrap_or_else(|poison| poison.into_inner());
        let same_project = current
            .as_ref()
            .is_some_and(|opened| opened.lock.key() == key);
        debug_assert_eq!(same_project, same_project_before_swap);
        let lock = if same_project {
            current.take().expect("serialized project switch").lock
        } else {
            new_lock.expect("new project lock acquired")
        };
        *current = Some(OpenProject {
            services: shared.clone(),
            lock,
            window_label: window_label.to_owned(),
        });
        drop(current);
        match shared.tasks.load() {
            Ok(tasks) => {
                for task in tasks {
                    if task.status == crate::types::task::TaskStatus::Running {
                        if let Err(error) = shared.tasks.set_status(
                            &task.id,
                            crate::types::task::TaskStatus::Failed,
                            task.rev,
                            Actor::System,
                        ) {
                            tauri_plugin_log::log::error!(
                                "Could not recover running task {} in {}: {error}",
                                task.id,
                                root.display()
                            );
                        }
                    }
                    for subtask in task
                        .sub_tasks
                        .unwrap_or_default()
                        .into_iter()
                        .filter(|item| item.status == crate::types::task::TaskStatus::Running)
                    {
                        if let Err(error) = shared.tasks.set_subtask_status(
                            &task.id,
                            &subtask.id,
                            crate::types::task::TaskStatus::Failed,
                            Actor::System,
                        ) {
                            tauri_plugin_log::log::error!(
                                "Could not recover running subtask {} in {}: {error}",
                                subtask.id,
                                root.display()
                            );
                        }
                    }
                }
            }
            Err(error) => {
                tauri_plugin_log::log::error!("Failed to load project {}: {error}", root.display());
            }
        }
        recover_interrupted_runs(&root, &shared.tasks, sink.as_ref());
        Ok(root)
    }
    pub fn services(&self) -> Result<Arc<ProjectServices>, ServiceError> {
        self.open
            .read()
            .map_err(|e| ServiceError::new(ServiceErrorCode::Io, e.to_string()))?
            .as_ref()
            .map(|opened| opened.services.clone())
            .ok_or_else(|| ServiceError::new(ServiceErrorCode::NoProject, "No project is open"))
    }
    pub fn root_path(&self) -> Result<Option<PathBuf>, ServiceError> {
        Ok(self
            .open
            .read()
            .map_err(|e| ServiceError::new(ServiceErrorCode::Io, e.to_string()))?
            .as_ref()
            .map(|opened| opened.services.root.clone()))
    }
    pub fn close(&self) -> Result<(), ServiceError> {
        let _switch = self
            .switch
            .lock()
            .map_err(|e| ServiceError::new(ServiceErrorCode::Io, e.to_string()))?;
        *self
            .open
            .write()
            .map_err(|e| ServiceError::new(ServiceErrorCode::Io, e.to_string()))? = None;
        Ok(())
    }
}

#[cfg(test)]
impl ProjectState {
    pub fn open(
        &self,
        path: impl AsRef<Path>,
        sink: impl EventSink + 'static,
    ) -> Result<PathBuf, ServiceError> {
        self.open_internal(path, sink, None, || Ok(()))
    }

    pub fn open_with_lock_dir(
        &self,
        path: impl AsRef<Path>,
        sink: impl EventSink + 'static,
        locks_dir: &Path,
    ) -> Result<PathBuf, ServiceError> {
        self.open_internal_at(path, sink, None, locks_dir, "", || Ok(()))
    }

    pub fn open_with_lock_dir_and_before_swap(
        &self,
        path: impl AsRef<Path>,
        sink: impl EventSink + 'static,
        locks_dir: &Path,
        before_swap: impl FnOnce() -> Result<(), ServiceError>,
    ) -> Result<PathBuf, ServiceError> {
        self.open_internal_at(path, sink, None, locks_dir, "", before_swap)
    }

}

struct SharedSink(Arc<dyn EventSink>);
impl EventSink for SharedSink {
    fn emit(&self, event: ChangeEvent) {
        self.0.emit(event);
    }
}
#[derive(Clone)]
pub struct TauriEventSink(pub tauri::AppHandle);
impl EventSink for TauriEventSink {
    fn emit(&self, event: ChangeEvent) {
        let Some((name, payload)) = event_parts(&event) else {
            return;
        };
        let _ = tauri::Emitter::emit(&self.0, name, payload);
    }
}
pub fn strip_windows_verbatim_prefix(path: &str) -> String {
    if let Some(path) = path.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{path}")
    } else if let Some(path) = path.strip_prefix(r"\\?\") {
        path.to_string()
    } else {
        path.to_string()
    }
}
pub fn event_parts(e: &ChangeEvent) -> Option<(&'static str, Value)> {
    let part = match e {
        ChangeEvent::TaskCreated(x) => ("task:created", serde_json::to_value(x)),
        ChangeEvent::TaskUpdated(x) => ("task:updated", serde_json::to_value(x)),
        ChangeEvent::TaskReloaded(x) => ("task:reloaded", serde_json::to_value(x)),
        ChangeEvent::TaskDeleted(id) => ("task:deleted", Ok(json!({"id":id}))),
        ChangeEvent::NoteCreated(x) => ("note:created", serde_json::to_value(x)),
        ChangeEvent::NoteUpdated(x) => ("note:updated", serde_json::to_value(x)),
        ChangeEvent::NoteReloaded(x) => ("note:reloaded", serde_json::to_value(x)),
        ChangeEvent::NoteDeleted(id) => ("note:deleted", Ok(json!({"id":id}))),
        ChangeEvent::ProjectReloaded => ("project:reloaded", Ok(json!({}))),
        ChangeEvent::RunStarted {
            run_id,
            task_id,
            workflow,
        } => (
            "run:started",
            Ok(json!({"runId":run_id,"taskId":task_id,"workflow":workflow})),
        ),
        ChangeEvent::RunLog { run_id, lines } => {
            ("run:log", Ok(json!({"runId":run_id,"lines":lines})))
        }
        ChangeEvent::RunFinished {
            run_id,
            task_id,
            outcome,
            reason,
        } => {
            let mut payload = json!({
                "runId":run_id,
                "taskId":task_id,
                "outcome":outcome,
            });
            if let Some(reason) = reason {
                payload["reason"] = json!(reason);
            }
            ("run:finished", Ok(payload))
        }
        ChangeEvent::RunStep {
            run_id,
            task_id,
            subtask_id,
            status,
            summary,
            reason,
        } => {
            let mut payload = json!({
                "runId":run_id,
                "taskId":task_id,
                "subtaskId":subtask_id,
                "status":status,
            });
            if let Some(summary) = summary {
                payload["summary"] = json!(summary);
            }
            if let Some(reason) = reason {
                payload["reason"] = json!(reason);
            }
            ("run:step", Ok(payload))
        }
        ChangeEvent::RunDeleted(run_id) => ("run:deleted", Ok(json!({"runId": run_id}))),
        ChangeEvent::ProposalCreated(x) => ("proposal:created", serde_json::to_value(x)),
        ChangeEvent::ProposalUpdated(x) => ("proposal:updated", serde_json::to_value(x)),
        ChangeEvent::ProposalDeleted(id) => ("proposal:deleted", Ok(json!({"id":id}))),
        ChangeEvent::PatchCreated(x) => ("patch:created", serde_json::to_value(x)),
        ChangeEvent::PatchUpdated(x) => ("patch:updated", serde_json::to_value(x)),
    };
    match part {
        (name, Ok(payload)) => Some((name, payload)),
        (name, Err(error)) => {
            tauri_plugin_log::log::error!(
                "Skipping {name} event; payload serialization failed: {error}"
            );
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        services::{
            runs::{workflows::WorkflowSource, RunRecord, RunStep},
            service_error::{RecordingSink, RunOutcome},
            storage::{FileRepository, Repository},
        },
        types::{
            note::NoteItem,
            proposal::{
                BatchTaskItem, Presentation, Proposal, ProposalKind, ProposalPayload,
                ProposalStatus, TasksPayload,
            },
            task::{TaskItem, TaskStatus},
        },
    };
    use std::fs;

    fn task_path(root: &Path, id: &str) -> PathBuf {
        root.join(".praide/tasks").join(format!("{id}.json"))
    }

    #[test]
    fn open_recovers_running_tasks_and_unfinished_runs_but_skips_malformed_runs() {
        let dir = tempfile::tempdir().unwrap();
        let repository = FileRepository::for_tasks(dir.path());
        let mut task_ids = Vec::new();
        let mut interrupted_subtask_id = None;
        for (title, status) in [
            ("running one", TaskStatus::Running),
            ("running two", TaskStatus::Running),
            ("ready", TaskStatus::Ready),
            ("review", TaskStatus::NeedsReview),
        ] {
            let mut task = TaskItem::new(title);
            task.status = status;
            if title == "running one" {
                let mut subtask = crate::types::task::SubTask::new("interrupted step");
                subtask.status = TaskStatus::Running;
                interrupted_subtask_id = Some(subtask.id.clone());
                task.sub_tasks = Some(vec![subtask]);
            }
            task_ids.push((repository.create(task).unwrap().id, status));
        }

        let run_directory = dir.path().join(".praide/runs/interrupted-run");
        fs::create_dir_all(&run_directory).unwrap();
        let record = RunRecord {
            run_id: "interrupted-run".into(),
            task_id: task_ids[0].0.clone(),
            workflow: "default".into(),
            source: WorkflowSource::Project,
            script_hash: "hash".into(),
            started_at: 1,
            ended_at: None,
            outcome: None,
            reason: None,
            summary: None,
            steps: vec![RunStep {
                subtask_id: interrupted_subtask_id.clone().unwrap(),
                started_at: 1,
                ended_at: None,
                outcome: None,
                summary: None,
                reason: None,
            }],
        };
        fs::write(
            run_directory.join("run.json"),
            serde_json::to_vec(&record).unwrap(),
        )
        .unwrap();
        let malformed_directory = dir.path().join(".praide/runs/malformed-run");
        fs::create_dir_all(&malformed_directory).unwrap();
        fs::write(malformed_directory.join("run.json"), "{").unwrap();

        let state = ProjectState::default();
        let sink = RecordingSink::default();
        state.open(dir.path(), sink.clone()).unwrap();

        let project = state.services().unwrap();
        for (task_id, original_status) in &task_ids {
            let recovered = project.tasks.get(task_id).unwrap();
            let expected = if *original_status == TaskStatus::Running {
                TaskStatus::Failed
            } else {
                *original_status
            };
            assert_eq!(recovered.status, expected);
        }
        let events = sink.events();
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, ChangeEvent::TaskUpdated(task) if task.status == TaskStatus::Failed))
                .count(),
            3
        );

        let recovered_run: RunRecord =
            serde_json::from_slice(&fs::read(run_directory.join("run.json")).unwrap()).unwrap();
        assert!(recovered_run.ended_at.is_some());
        assert_eq!(recovered_run.outcome, Some(RunOutcome::Failed));
        assert_eq!(
            recovered_run.reason.as_deref(),
            Some("interrupted (app closed during run)")
        );
        assert_eq!(recovered_run.steps[0].outcome, Some(RunOutcome::Failed));
        assert_eq!(
            recovered_run.steps[0].reason.as_deref(),
            Some("interrupted")
        );
        let recovered_task = project.tasks.get(&task_ids[0].0).unwrap();
        assert_eq!(
            recovered_task.sub_tasks.as_ref().unwrap()[0].status,
            TaskStatus::Failed
        );
        assert!(events.iter().any(|event| matches!(
            event,
            ChangeEvent::RunStep { subtask_id, status: TaskStatus::Failed, reason: Some(reason), .. }
                if Some(subtask_id) == interrupted_subtask_id.as_ref() && reason == "interrupted"
        )));
        assert_eq!(
            fs::read_to_string(malformed_directory.join("run.json")).unwrap(),
            "{"
        );
    }
    #[test]
    fn same_project_reuses_lock_and_close_releases_it() {
        let dir = tempfile::tempdir().unwrap();
        let locks = tempfile::tempdir().unwrap();
        let state = ProjectState::default();
        state
            .open_with_lock_dir(dir.path(), RecordingSink::default(), locks.path())
            .unwrap();
        state
            .open_with_lock_dir(dir.path(), RecordingSink::default(), locks.path())
            .unwrap();
        assert!(matches!(
            project_lock::acquire(
                locks.path(),
                &dir.path().canonicalize().unwrap().to_string_lossy(),
                &LockInfo {
                    pid: 1,
                    window_label: String::new(),
                    path: String::new(),
                    schema_version: 1,
                }
            ),
            Err(LockError::AlreadyHeld)
        ));
        state.close().unwrap();
        assert!(project_lock::acquire(
            locks.path(),
            &dir.path().canonicalize().unwrap().to_string_lossy(),
            &LockInfo {
                pid: 1,
                window_label: String::new(),
                path: String::new(),
                schema_version: 1,
            }
        )
        .is_ok());
    }

    #[test]
    fn held_window_label_survives_holder_sidecar_deletion() {
        let dir = tempfile::tempdir().unwrap();
        let locks = tempfile::tempdir().unwrap();
        let state = ProjectState::default();
        state
            .open_internal_at(
                dir.path(),
                RecordingSink::default(),
                None,
                locks.path(),
                "window-label-test",
                || Ok(()),
            )
            .unwrap();
        let sidecar = locks.path().join(format!(
            "{}.json",
            project_lock::path_key(&dir.path().canonicalize().unwrap().to_string_lossy())
        ));
        fs::remove_file(sidecar).unwrap();
        assert_eq!(
            state.held_window_label().as_deref(),
            Some("window-label-test")
        );
    }

    #[test]
    fn refused_second_open_does_not_recover_interrupted_work() {
        let dir = tempfile::tempdir().unwrap();
        let locks = tempfile::tempdir().unwrap();
        let first = ProjectState::default();
        first
            .open_with_lock_dir(dir.path(), RecordingSink::default(), locks.path())
            .unwrap();
        let task = first
            .services()
            .unwrap()
            .tasks
            .create(TaskItem::new("running"))
            .unwrap();
        first
            .services()
            .unwrap()
            .tasks
            .set_status(&task.id, TaskStatus::Running, task.rev, Actor::System)
            .unwrap();
        let second = ProjectState::default();
        let mut before_swap_called = false;
        assert_eq!(
            second
                .open_with_lock_dir_and_before_swap(
                    dir.path(),
                    RecordingSink::default(),
                    locks.path(),
                    || {
                        before_swap_called = true;
                        Ok(())
                    },
                )
                .unwrap_err()
                .code,
            ServiceErrorCode::AlreadyOpen
        );
        assert!(!before_swap_called);
        assert_eq!(
            first
                .services()
                .unwrap()
                .tasks
                .get(&task.id)
                .unwrap()
                .status,
            TaskStatus::Running
        );
    }

    #[test]
    fn locked_switch_failure_preserves_current_project() {
        let x = tempfile::tempdir().unwrap();
        let y = tempfile::tempdir().unwrap();
        let locks = tempfile::tempdir().unwrap();
        let state = ProjectState::default();
        state
            .open_with_lock_dir(x.path(), RecordingSink::default(), locks.path())
            .unwrap();
        let _other = project_lock::acquire(
            locks.path(),
            &y.path().canonicalize().unwrap().to_string_lossy(),
            &LockInfo {
                pid: 1,
                window_label: String::new(),
                path: String::new(),
                schema_version: 1,
            },
        )
        .unwrap();
        assert_eq!(
            state
                .open_with_lock_dir(y.path(), RecordingSink::default(), locks.path())
                .unwrap_err()
                .code,
            ServiceErrorCode::AlreadyOpen
        );
        assert_eq!(
            state.root_path().unwrap().unwrap(),
            PathBuf::from(strip_windows_verbatim_prefix(
                &x.path().canonicalize().unwrap().to_string_lossy()
            ))
        );
        assert!(matches!(
            project_lock::acquire(
                locks.path(),
                &x.path().canonicalize().unwrap().to_string_lossy(),
                &LockInfo {
                    pid: 1,
                    window_label: String::new(),
                    path: String::new(),
                    schema_version: 1,
                },
            ),
            Err(LockError::AlreadyHeld)
        ));
    }

    #[test]
    fn before_swap_runs_before_old_lock_is_released() {
        let x = tempfile::tempdir().unwrap();
        let y = tempfile::tempdir().unwrap();
        let locks = tempfile::tempdir().unwrap();
        let state = ProjectState::default();
        state
            .open_with_lock_dir(x.path(), RecordingSink::default(), locks.path())
            .unwrap();
        let mut observed_old_lock = false;
        state
            .open_with_lock_dir_and_before_swap(
                y.path(),
                RecordingSink::default(),
                locks.path(),
                || {
                    assert!(matches!(
                        project_lock::acquire(
                            locks.path(),
                            &x.path().canonicalize().unwrap().to_string_lossy(),
                            &LockInfo {
                                pid: 1,
                                window_label: String::new(),
                                path: String::new(),
                                schema_version: 1,
                            },
                        ),
                        Err(LockError::AlreadyHeld)
                    ));
                    observed_old_lock = true;
                    Ok(())
                },
            )
            .unwrap();
        assert!(observed_old_lock);
    }

    #[test]
    fn before_swap_can_read_project_state_without_deadlocking() {
        use std::{sync::mpsc, thread, time::Duration};

        let x = tempfile::tempdir().unwrap();
        let y = tempfile::tempdir().unwrap();
        let locks = tempfile::tempdir().unwrap();
        let state = Arc::new(ProjectState::default());
        state
            .open_with_lock_dir(x.path(), RecordingSink::default(), locks.path())
            .unwrap();
        let expected_x = PathBuf::from(strip_windows_verbatim_prefix(
            &x.path().canonicalize().unwrap().to_string_lossy(),
        ));
        let next_path = y.path().to_path_buf();
        let locks_dir = locks.path().to_path_buf();
        let callback_state = state.clone();
        let (send, receive) = mpsc::channel();
        let worker = thread::spawn(move || {
            let result = callback_state.open_with_lock_dir_and_before_swap(
                next_path,
                RecordingSink::default(),
                &locks_dir,
                || {
                    assert_eq!(callback_state.services()?.root, expected_x);
                    assert_eq!(callback_state.root_path()?, Some(expected_x));
                    Ok(())
                },
            );
            send.send(result).unwrap();
        });
        receive
            .recv_timeout(Duration::from_secs(3))
            .expect("before_swap deadlocked while reading ProjectState")
            .unwrap();
        worker.join().unwrap();
    }

    #[test]
    fn before_swap_failure_preserves_old_project_and_releases_new_lock() {
        let x = tempfile::tempdir().unwrap();
        let y = tempfile::tempdir().unwrap();
        let locks = tempfile::tempdir().unwrap();
        let state = ProjectState::default();
        state
            .open_with_lock_dir(x.path(), RecordingSink::default(), locks.path())
            .unwrap();
        let error = ServiceError::new(ServiceErrorCode::Io, "cancel failed");
        assert_eq!(
            state
                .open_with_lock_dir_and_before_swap(
                    y.path(),
                    RecordingSink::default(),
                    locks.path(),
                    || Err(error.clone()),
                )
                .unwrap_err(),
            error
        );
        assert_eq!(
            state.root_path().unwrap().unwrap(),
            PathBuf::from(strip_windows_verbatim_prefix(
                &x.path().canonicalize().unwrap().to_string_lossy()
            ))
        );
        assert!(matches!(
            project_lock::acquire(
                locks.path(),
                &x.path().canonicalize().unwrap().to_string_lossy(),
                &LockInfo {
                    pid: 1,
                    window_label: String::new(),
                    path: String::new(),
                    schema_version: 1,
                },
            ),
            Err(LockError::AlreadyHeld)
        ));
        let y_lock = project_lock::acquire(
            locks.path(),
            &y.path().canonicalize().unwrap().to_string_lossy(),
            &LockInfo {
                pid: 1,
                window_label: String::new(),
                path: String::new(),
                schema_version: 1,
            },
        );
        assert!(y_lock.is_ok());
    }
    #[test]
    fn classifies_only_direct_valid_task_and_note_ids() {
        let root = PathBuf::from(if cfg!(windows) { r"C:\work" } else { "/work" });
        let paths = [
            ".praide/tasks/valid-id.json",
            ".praide/notes/n1.json",
            ".praide/tasks/../x.json",
            ".praide/tasks/nested/x.json",
            ".praide/tasks/a.tmp",
            ".other/tasks/x.json",
        ]
        .iter()
        .map(|p| root.join(p))
        .collect::<Vec<_>>();
        assert_eq!(
            classify_changed_paths(&root, &paths),
            vec![
                ChangedRecord::Task("valid-id".into()),
                ChangedRecord::Note("n1".into())
            ]
        );
    }
    #[test]
    fn all_event_parts_have_exact_names_and_payloads() {
        let mut t = TaskItem::new("t");
        t.id = "task-id".into();
        t.created_at = 1;
        t.rev = 2;
        let mut n = NoteItem::new("n");
        n.id = "note-id".into();
        n.created_at = 3;
        n.rev = 4;
        let proposal = Proposal {
            id: "proposal-id".into(),
            kind: ProposalKind::Task,
            status: ProposalStatus::Pending,
            run_id: "run-id".into(),
            task_id: Some("task-id".into()),
            workflow: "default".into(),
            payload: ProposalPayload::Task(crate::services::task_service::NewTask {
                title: "title".into(),
                description: None,
                anchors: None,
                linked_note_ids: None,
                sub_tasks: None,
                depends_on: None,
                acceptance_criteria: None,
                branch: None,
            }),
            presentation: Presentation::Notify,
            seen_at: None,
            created_task_id: None,
            created_task_ids: None,
            created_at: 5,
            decided_at: None,
            schema_version: 1,
            rev: 7,
        };
        let batch_proposal = Proposal {
            id: "batch-id".into(),
            kind: ProposalKind::Tasks,
            status: ProposalStatus::Pending,
            run_id: "run-id".into(),
            task_id: Some("task-id".into()),
            workflow: "default".into(),
            payload: ProposalPayload::Tasks(TasksPayload {
                source_task_id: None,
                items: vec![BatchTaskItem {
                    key: "one".into(),
                    title: "first".into(),
                    description: None,
                    anchors: None,
                    linked_note_ids: None,
                    sub_tasks: None,
                    depends_on: None,
                    depends_on_key: None,
                    acceptance_criteria: None,
                    branch: None,
                }],
            }),
            presentation: Presentation::Notify,
            seen_at: None,
            created_task_id: None,
            created_task_ids: None,
            created_at: 5,
            decided_at: None,
            schema_version: 1,
            rev: 7,
        };
        let batch_event_json = r#"{"createdAt":5,"id":"batch-id","kind":"tasks","payload":{"items":[{"acceptanceCriteria":null,"anchors":null,"branch":null,"dependsOn":null,"dependsOnKey":null,"description":null,"key":"one","linkedNoteIds":null,"subTasks":null,"title":"first"}],"sourceTaskId":null},"presentation":"notify","rev":7,"runId":"run-id","schemaVersion":1,"status":"pending","taskId":"task-id","workflow":"default"}"#;
        let cases = vec![
            (
                ChangeEvent::TaskCreated(t.clone()),
                "task:created",
                r#"{"createdAt":1,"id":"task-id","rev":2,"schemaVersion":2,"status":"ready","title":"t"}"#,
            ),
            (
                ChangeEvent::TaskUpdated(t.clone()),
                "task:updated",
                r#"{"createdAt":1,"id":"task-id","rev":2,"schemaVersion":2,"status":"ready","title":"t"}"#,
            ),
            (
                ChangeEvent::TaskReloaded(t.clone()),
                "task:reloaded",
                r#"{"createdAt":1,"id":"task-id","rev":2,"schemaVersion":2,"status":"ready","title":"t"}"#,
            ),
            (
                ChangeEvent::TaskDeleted("task-id".into()),
                "task:deleted",
                r#"{"id":"task-id"}"#,
            ),
            (
                ChangeEvent::NoteCreated(n.clone()),
                "note:created",
                r#"{"anchors":[],"content":"n","createdAt":3,"id":"note-id","rev":4,"schemaVersion":1,"status":"open"}"#,
            ),
            (
                ChangeEvent::NoteUpdated(n.clone()),
                "note:updated",
                r#"{"anchors":[],"content":"n","createdAt":3,"id":"note-id","rev":4,"schemaVersion":1,"status":"open"}"#,
            ),
            (
                ChangeEvent::NoteReloaded(n.clone()),
                "note:reloaded",
                r#"{"anchors":[],"content":"n","createdAt":3,"id":"note-id","rev":4,"schemaVersion":1,"status":"open"}"#,
            ),
            (
                ChangeEvent::NoteDeleted("note-id".into()),
                "note:deleted",
                r#"{"id":"note-id"}"#,
            ),
            (ChangeEvent::ProjectReloaded, "project:reloaded", r#"{}"#),
            (
                ChangeEvent::RunStarted {
                    run_id: "run-id".into(),
                    task_id: "task-id".into(),
                    workflow: "hello".into(),
                },
                "run:started",
                r#"{"runId":"run-id","taskId":"task-id","workflow":"hello"}"#,
            ),
            (
                ChangeEvent::RunLog {
                    run_id: "run-id".into(),
                    lines: vec!["one".into(), "two".into()],
                },
                "run:log",
                r#"{"lines":["one","two"],"runId":"run-id"}"#,
            ),
            (
                ChangeEvent::RunFinished {
                    run_id: "run-id".into(),
                    task_id: "task-id".into(),
                    outcome: crate::services::service_error::RunOutcome::NeedsReview,
                    reason: Some("done".into()),
                },
                "run:finished",
                r#"{"outcome":"needs_review","reason":"done","runId":"run-id","taskId":"task-id"}"#,
            ),
            (
                ChangeEvent::RunFinished {
                    run_id: "run-id".into(),
                    task_id: "task-id".into(),
                    outcome: crate::services::service_error::RunOutcome::Failed,
                    reason: None,
                },
                "run:finished",
                r#"{"outcome":"failed","runId":"run-id","taskId":"task-id"}"#,
            ),
            (
                ChangeEvent::RunStep {
                    run_id: "run-id".into(),
                    task_id: "task-id".into(),
                    subtask_id: "subtask-id".into(),
                    status: TaskStatus::Failed,
                    summary: Some("last".into()),
                    reason: Some("why".into()),
                },
                "run:step",
                r#"{"reason":"why","runId":"run-id","status":"failed","subtaskId":"subtask-id","summary":"last","taskId":"task-id"}"#,
            ),
            (
                ChangeEvent::ProposalCreated(proposal.clone()),
                "proposal:created",
                r#"{"createdAt":5,"id":"proposal-id","kind":"task","payload":{"acceptanceCriteria":null,"anchors":null,"branch":null,"dependsOn":null,"description":null,"linkedNoteIds":null,"subTasks":null,"title":"title"},"presentation":"notify","rev":7,"runId":"run-id","schemaVersion":1,"status":"pending","taskId":"task-id","workflow":"default"}"#,
            ),
            (
                ChangeEvent::ProposalUpdated(proposal.clone()),
                "proposal:updated",
                r#"{"createdAt":5,"id":"proposal-id","kind":"task","payload":{"acceptanceCriteria":null,"anchors":null,"branch":null,"dependsOn":null,"description":null,"linkedNoteIds":null,"subTasks":null,"title":"title"},"presentation":"notify","rev":7,"runId":"run-id","schemaVersion":1,"status":"pending","taskId":"task-id","workflow":"default"}"#,
            ),
            (
                ChangeEvent::ProposalCreated(batch_proposal.clone()),
                "proposal:created",
                batch_event_json,
            ),
            (
                ChangeEvent::ProposalUpdated(batch_proposal),
                "proposal:updated",
                batch_event_json,
            ),
            (
                ChangeEvent::ProposalDeleted("proposal-id".into()),
                "proposal:deleted",
                r#"{"id":"proposal-id"}"#,
            ),
            (
                ChangeEvent::PatchCreated(crate::services::runs::files::PatchSummary {
                    id: "patch-id".into(),
                    run_id: "run-id".into(),
                    task_id: "task-id".into(),
                    subtask_id: Some("subtask-id".into()),
                    title: "Patch title".into(),
                    summary: Some("Patch summary".into()),
                    status: crate::services::runs::files::PatchStatus::Pending,
                    created_at: 8,
                    applied_at: None,
                }),
                "patch:created",
                r#"{"createdAt":8,"id":"patch-id","runId":"run-id","status":"pending","subtaskId":"subtask-id","summary":"Patch summary","taskId":"task-id","title":"Patch title"}"#,
            ),
            (
                ChangeEvent::PatchUpdated(crate::services::runs::files::PatchSummary {
                    id: "patch-id".into(),
                    run_id: "run-id".into(),
                    task_id: "task-id".into(),
                    subtask_id: None,
                    title: "Patch title".into(),
                    summary: None,
                    status: crate::services::runs::files::PatchStatus::Applied,
                    created_at: 8,
                    applied_at: Some(9),
                }),
                "patch:updated",
                r#"{"appliedAt":9,"createdAt":8,"id":"patch-id","runId":"run-id","status":"applied","taskId":"task-id","title":"Patch title"}"#,
            ),
        ];
        for (event, name, payload) in cases {
            let (actual_name, actual) = event_parts(&event).unwrap();
            assert_eq!(actual_name, name);
            assert_eq!(actual.to_string(), payload);
        }
    }

    #[test]
    fn windows_verbatim_paths_are_normalized() {
        assert_eq!(strip_windows_verbatim_prefix(r"\\?\C:\x"), r"C:\x");
        assert_eq!(
            strip_windows_verbatim_prefix(r"\\?\UNC\srv\share"),
            r"\\srv\share"
        );
        assert_eq!(strip_windows_verbatim_prefix(r"C:\x"), r"C:\x");
    }

    struct RootCheckingSink {
        state: Arc<ProjectState>,
        expected: PathBuf,
    }
    impl EventSink for RootCheckingSink {
        fn emit(&self, event: ChangeEvent) {
            if matches!(event, ChangeEvent::ProjectReloaded) {
                assert_eq!(self.state.services().unwrap().root, self.expected);
            }
        }
    }
    #[test]
    fn project_reloaded_sink_observes_new_project_state() {
        let state = Arc::new(ProjectState::default());
        let dir = tempfile::tempdir().unwrap();
        let expected = PathBuf::from(strip_windows_verbatim_prefix(
            &dir.path().canonicalize().unwrap().to_string_lossy(),
        ));
        state
            .open(
                dir.path(),
                RootCheckingSink {
                    state: state.clone(),
                    expected: expected.clone(),
                },
            )
            .unwrap();
        assert_eq!(state.services().unwrap().root, expected);
    }

    #[test]
    fn corrupt_json_retries_once_then_emits_project_reloaded() {
        let dir = tempfile::tempdir().unwrap();
        let state = ProjectState::default();
        let sink = RecordingSink::default();
        let root = state.open(dir.path(), sink.clone()).unwrap();
        sink.take();
        let path = task_path(&root, "broken");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "{").unwrap();
        let mut retries = 0;
        state.reload_changed_with_retry(&root, &[path], || retries += 1);
        assert_eq!(retries, 1);
        assert_eq!(sink.events(), vec![ChangeEvent::ProjectReloaded]);
    }

    #[test]
    fn partial_task_file_becoming_valid_on_retry_emits_task_reloaded_only() {
        let dir = tempfile::tempdir().unwrap();
        let state = ProjectState::default();
        let sink = RecordingSink::default();
        let root = state.open(dir.path(), sink.clone()).unwrap();
        sink.take();
        let path = task_path(&root, "partial");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "{").unwrap();
        let mut task = TaskItem::new("completed write");
        task.id = "partial".into();
        let bytes = serde_json::to_vec_pretty(&task).unwrap();
        state.reload_changed_with_retry(&root, &[path], || {
            fs::write(task_path(&root, "partial"), &bytes).unwrap()
        });
        let events = sink.events();
        assert!(events.iter().any(|event| matches!(event, ChangeEvent::TaskReloaded(item) if item.title == "completed write")));
        assert!(!events
            .iter()
            .any(|event| matches!(event, ChangeEvent::ProjectReloaded)));
    }

    #[test]
    fn reconcile_write_is_recognized_as_own_write_without_a_second_event() {
        let dir = tempfile::tempdir().unwrap();
        let state = ProjectState::default();
        let sink = RecordingSink::default();
        let root = state.open(dir.path(), sink.clone()).unwrap();
        let project = state.services().unwrap();
        let mut blocker = TaskItem::new("blocker");
        blocker.id = "blocker".into();
        blocker.status = TaskStatus::Blocked;
        let blocker = project.tasks.create(blocker).unwrap();
        let mut dependent = TaskItem::new("dependent");
        dependent.id = "dependent".into();
        dependent.depends_on = Some(blocker.id.clone());
        let dependent = project.tasks.create(dependent).unwrap();
        sink.take();

        let mut externally_completed = blocker;
        externally_completed.status = TaskStatus::Completed;
        let blocker_path = task_path(&root, "blocker");
        fs::write(
            &blocker_path,
            serde_json::to_vec_pretty(&externally_completed).unwrap(),
        )
        .unwrap();
        state.reload_changed(&root, &[blocker_path]);
        assert_eq!(
            project.tasks.get(&dependent.id).unwrap().status,
            TaskStatus::Ready
        );
        assert!(sink.events().iter().any(
            |event| matches!(event, ChangeEvent::TaskUpdated(item) if item.id == dependent.id)
        ));

        sink.take();
        state.reload_changed(&root, &[task_path(&root, "dependent")]);
        assert!(sink.events().is_empty());
    }

    #[test]
    fn watcher_batches_without_project_and_for_previous_project_are_ignored() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let state = ProjectState::default();
        let first_sink = RecordingSink::default();
        let second_sink = RecordingSink::default();
        let first_root = PathBuf::from(strip_windows_verbatim_prefix(
            &first.path().canonicalize().unwrap().to_string_lossy(),
        ));
        state.reload_changed(&first_root, &[task_path(&first_root, "task")]);
        state.open(first.path(), first_sink.clone()).unwrap();
        let mut first_task = TaskItem::new("first");
        first_task.id = "task".into();
        fs::create_dir_all(task_path(&first_root, "task").parent().unwrap()).unwrap();
        fs::write(
            task_path(&first_root, "task"),
            serde_json::to_vec(&first_task).unwrap(),
        )
        .unwrap();
        state.reload_changed(&first_root, &[task_path(&first_root, "task")]);
        assert!(first_sink
            .events()
            .iter()
            .any(|event| matches!(event, ChangeEvent::TaskReloaded(_))));

        let second_root = state.open(second.path(), second_sink.clone()).unwrap();
        second_sink.take();
        first_sink.take();
        let mut changed_first = first_task.clone();
        changed_first.title = "stale project".into();
        fs::write(
            task_path(&first_root, "task"),
            serde_json::to_vec(&changed_first).unwrap(),
        )
        .unwrap();
        state.reload_changed(&first_root, &[task_path(&first_root, "task")]);
        assert!(first_sink.events().is_empty());
        assert!(second_sink.events().is_empty());

        let mut second_task = TaskItem::new("second");
        second_task.id = "task".into();
        fs::create_dir_all(task_path(&second_root, "task").parent().unwrap()).unwrap();
        fs::write(
            task_path(&second_root, "task"),
            serde_json::to_vec(&second_task).unwrap(),
        )
        .unwrap();
        state.reload_changed(&second_root, &[task_path(&second_root, "task")]);
        assert!(second_sink.events().iter().any(
            |event| matches!(event, ChangeEvent::TaskReloaded(item) if item.title == "second")
        ));
    }
}
