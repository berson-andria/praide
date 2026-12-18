use crate::services::{
    models::Registry,
    project::{ProjectState, TauriEventSink},
    runs::files::RunFeedback,
    runs::workflows::{WorkflowCreated, WorkflowStatus, WorkflowTemplate, WorkflowTrustStatus},
    runs::{RunManager, RunPlan, RunRecord},
    service_error::ServiceError,
};
use serde::Serialize;
use std::sync::Arc;
use tauri::{AppHandle, Manager, State};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchGetResponse {
    #[serde(flatten)]
    patch: crate::services::runs::files::Patch,
    journaled: bool,
}

#[tauri::command]
pub async fn run_start(
    task_id: String,
    expected_rev: u64,
    feedback: Option<RunFeedback>,
    app: AppHandle,
    projects: State<'_, ProjectState>,
    runs: State<'_, RunManager>,
) -> Result<RunRecord, ServiceError> {
    let registry = match app.path().app_data_dir() {
        Ok(directory) => Registry::load(&directory),
        Err(error) => {
            tauri_plugin_log::log::warn!("Could not locate user settings directory: {error}");
            Registry::default()
        }
    };
    runs.run_start_with_feedback(
        &projects,
        task_id,
        expected_rev,
        feedback,
        Arc::new(registry),
        Arc::new(TauriEventSink(app)),
    )
}

#[tauri::command]
pub async fn run_start_standalone(
    message: String,
    app: AppHandle,
    projects: State<'_, ProjectState>,
    runs: State<'_, RunManager>,
) -> Result<RunRecord, ServiceError> {
    let registry = app
        .path()
        .app_data_dir()
        .map(|directory| Registry::load(&directory))
        .unwrap_or_default();
    runs.run_start_standalone(
        &projects,
        message,
        Arc::new(registry),
        Arc::new(TauriEventSink(app)),
    )
}

#[tauri::command]
pub async fn run_cancel(runs: State<'_, RunManager>) -> Result<(), ServiceError> {
    runs.run_cancel()
}

#[tauri::command]
pub async fn run_plan(
    task_id: String,
    projects: State<'_, ProjectState>,
    runs: State<'_, RunManager>,
) -> Result<RunPlan, ServiceError> {
    runs.run_plan(&projects, &task_id)
}

#[tauri::command]
pub async fn run_get(
    run_id: Option<String>,
    projects: State<'_, ProjectState>,
    runs: State<'_, RunManager>,
) -> Result<Option<RunRecord>, ServiceError> {
    match run_id {
        Some(run_id) => runs.run_get_by_id(&projects, &run_id).map(Some),
        None => runs.run_get(),
    }
}

#[tauri::command]
pub async fn run_list(
    limit: u32,
    projects: State<'_, ProjectState>,
    runs: State<'_, RunManager>,
) -> Result<Vec<RunRecord>, ServiceError> {
    runs.run_list(&projects, limit)
}

#[tauri::command]
pub async fn run_delete(
    run_id: String,
    app: AppHandle,
    projects: State<'_, ProjectState>,
    runs: State<'_, RunManager>,
) -> Result<(), ServiceError> {
    runs.run_delete(&projects, &run_id, Arc::new(TauriEventSink(app)))
}

#[tauri::command]
pub async fn run_log(
    run_id: String,
    max_lines: u32,
    projects: State<'_, ProjectState>,
    runs: State<'_, RunManager>,
) -> Result<Vec<String>, ServiceError> {
    runs.run_log(&projects, &run_id, max_lines)
}

#[tauri::command]
pub async fn workflow_status(
    projects: State<'_, ProjectState>,
    runs: State<'_, RunManager>,
) -> Result<WorkflowStatus, ServiceError> {
    runs.workflow_status(&projects)
}

#[tauri::command]
pub async fn workflow_choose(
    scope: String,
    projects: State<'_, ProjectState>,
    runs: State<'_, RunManager>,
) -> Result<(), ServiceError> {
    runs.workflow_choose(&projects, &scope)
}

#[tauri::command]
pub async fn workflow_choice_clear(
    projects: State<'_, ProjectState>,
    runs: State<'_, RunManager>,
) -> Result<(), ServiceError> {
    runs.workflow_choice_clear(&projects)
}

#[tauri::command]
pub async fn workflow_make_global(
    replace: Option<bool>,
    projects: State<'_, ProjectState>,
    runs: State<'_, RunManager>,
) -> Result<crate::services::runs::workflows::WorkflowMadeGlobal, ServiceError> {
    runs.workflow_make_global(&projects, replace)
}

#[tauri::command]
pub async fn workflow_templates(
    runs: State<'_, RunManager>,
) -> Result<Vec<WorkflowTemplate>, ServiceError> {
    runs.workflow_templates()
}

#[tauri::command]
pub async fn workflow_template_get(
    id: String,
    runs: State<'_, RunManager>,
) -> Result<String, ServiceError> {
    runs.workflow_template_get(&id)
}

#[tauri::command]
pub async fn workflow_create(
    scope: String,
    template: String,
    projects: State<'_, ProjectState>,
    runs: State<'_, RunManager>,
) -> Result<WorkflowCreated, ServiceError> {
    runs.workflow_create(&projects, &scope, &template)
}

#[tauri::command]
pub async fn workspace_trust_status(
    projects: State<'_, ProjectState>,
    runs: State<'_, RunManager>,
) -> Result<WorkflowTrustStatus, ServiceError> {
    runs.workspace_trust_status(&projects)
}

#[tauri::command]
pub async fn workspace_trust(
    hash: String,
    projects: State<'_, ProjectState>,
    runs: State<'_, RunManager>,
) -> Result<(), ServiceError> {
    runs.workspace_trust(&projects, &hash)
}

#[tauri::command]
pub async fn workspace_trust_revoke(
    projects: State<'_, ProjectState>,
    runs: State<'_, RunManager>,
) -> Result<(), ServiceError> {
    runs.workspace_trust_revoke(&projects)
}

#[tauri::command]
pub async fn patch_list(
    run_id: Option<String>,
    task_id: Option<String>,
    projects: State<'_, ProjectState>,
    runs: State<'_, RunManager>,
) -> Result<Vec<crate::services::runs::files::PatchSummary>, ServiceError> {
    runs.patch_list(&projects, run_id.as_deref(), task_id.as_deref())
}

#[tauri::command]
pub async fn patch_get(
    run_id: String,
    patch_id: String,
    projects: State<'_, ProjectState>,
    runs: State<'_, RunManager>,
) -> Result<PatchGetResponse, ServiceError> {
    let patch = runs.patch_get(&projects, &run_id, &patch_id)?;
    let journaled = crate::services::runs::files::patch_has_journal(
        projects.services()?.as_ref(),
        &run_id,
        &patch_id,
    )?;
    Ok(PatchGetResponse { patch, journaled })
}

#[tauri::command]
pub async fn patch_view(
    run_id: String,
    patch_id: String,
    projects: State<'_, ProjectState>,
    runs: State<'_, RunManager>,
) -> Result<crate::services::runs::files::PatchView, ServiceError> {
    runs.patch_view(&projects, &run_id, &patch_id)
}

#[tauri::command]
pub async fn patch_thinking(
    run_id: String,
    patch_id: String,
    offset: u64,
    projects: State<'_, ProjectState>,
    runs: State<'_, RunManager>,
) -> Result<crate::services::runs::files::PatchThinkingChunk, ServiceError> {
    runs.patch_thinking(&projects, &run_id, &patch_id, offset)
}

#[tauri::command]
pub async fn patch_discard(
    run_id: String,
    patch_id: String,
    force: Option<bool>,
    app: AppHandle,
    projects: State<'_, ProjectState>,
    runs: State<'_, RunManager>,
) -> Result<crate::services::runs::files::PatchSummary, ServiceError> {
    runs.patch_discard(
        &projects,
        &run_id,
        &patch_id,
        force.unwrap_or(false),
        Arc::new(TauriEventSink(app)),
    )
}

#[tauri::command]
pub async fn patch_apply(
    run_id: String,
    patch_id: String,
    app: AppHandle,
    projects: State<'_, ProjectState>,
    runs: State<'_, RunManager>,
) -> Result<crate::services::runs::files::PatchSummary, ServiceError> {
    runs.patch_apply(&projects, &run_id, &patch_id, Arc::new(TauriEventSink(app)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patch_get_response_flattens_record_and_journal_flag() {
        let patch: crate::services::runs::files::Patch =
            serde_json::from_value(serde_json::json!({
                "id": "patch",
                "runId": "run",
                "taskId": "task",
                "status": "pending",
                "createdAt": 1,
                "files": []
            }))
            .unwrap();
        let response = serde_json::to_value(PatchGetResponse {
            patch,
            journaled: true,
        })
        .unwrap();

        assert_eq!(response["journaled"], true);
        assert_eq!(response["id"], "patch");
        assert!(response.get("patch").is_none());
    }
}
