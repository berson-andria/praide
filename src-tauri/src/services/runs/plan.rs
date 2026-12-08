use crate::services::{project::ProjectServices, service_error::ServiceError};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::files;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Start,
    Retry,
    Resume,
    TaskChanged,
    AppendFeedback,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RunPlanKind {
    Start,
    Retry,
    Resume,
    TaskChanged,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RunPlanBlockerReason {
    Running,
    PendingPatch,
    JournaledFailure,
    Unchanged,
    Dependency,
    NoRun,
    TaskStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunPlanBlocker {
    pub code: crate::services::service_error::ServiceErrorCode,
    pub reason: RunPlanBlockerReason,
    pub message: String,
}

impl From<RunPlanBlocker> for ServiceError {
    fn from(blocker: RunPlanBlocker) -> Self {
        Self::new(blocker.code, blocker.message)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunPlanPatch {
    pub id: String,
    pub index: usize,
    pub status: files::PatchStatus,
    pub attempt: u32,
    pub journaled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunPlanRun {
    pub allowed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<RunPlanKind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocker: Option<RunPlanBlocker>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunPlanFeedback {
    pub allowed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocker: Option<RunPlanBlocker>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunPlan {
    pub task_id: String,
    pub task_rev: u64,
    pub patch_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_patch: Option<RunPlanPatch>,
    pub stale: bool,
    pub run: RunPlanRun,
    pub feedback: RunPlanFeedback,
}

pub struct RunDecisionContext {
    pub active_run: bool,
    pub dependency_completed: bool,
    pub existing_run: Option<super::RunRecord>,
    pub existing_patches: Vec<(usize, files::Patch)>,
    pub last_patch_journaled: bool,
    pub task_hash: String,
}

pub fn load_run_decision_context(
    project: &ProjectServices,
    task: &crate::types::task::TaskItem,
    active_run: bool,
) -> Result<RunDecisionContext, ServiceError> {
    let dependency_completed = !task.depends_on.as_ref().is_some_and(|dependency_id| {
        project
            .tasks
            .get(dependency_id)
            .map(|dependency| dependency.status != crate::types::task::TaskStatus::Completed)
            .unwrap_or(true)
    });
    let mut existing_run = super::task_run_record(project, task)?;
    let mut existing_patches = Vec::new();
    if let Some(record) = existing_run.as_ref() {
        existing_patches = files::patch_records(project, &record.run_id)?;
        if existing_patches.is_empty() {
            existing_run = None;
        }
    }
    let last_patch_journaled = match (existing_run.as_ref(), existing_patches.last()) {
        (Some(record), Some((_, last_patch))) => {
            files::patch_has_journal(project, &record.run_id, &last_patch.id)?
        }
        _ => false,
    };
    let task_hash = task_hash(task).map_err(|error| {
        ServiceError::new(
            crate::services::service_error::ServiceErrorCode::Io,
            error.to_string(),
        )
    })?;
    Ok(RunDecisionContext {
        active_run,
        dependency_completed,
        existing_run,
        existing_patches,
        last_patch_journaled,
        task_hash,
    })
}

pub fn decide(
    task: &crate::types::task::TaskItem,
    ctx: &RunDecisionContext,
    feedback_present: bool,
) -> Result<Decision, RunPlanBlocker> {
    use crate::types::task::TaskStatus;

    if ctx.active_run || task.status == TaskStatus::Running {
        return Err(RunPlanBlocker {
            code: crate::services::service_error::ServiceErrorCode::RunActive,
            reason: RunPlanBlockerReason::Running,
            message: "A workflow run is already active".into(),
        });
    }
    if !ctx.dependency_completed {
        return Err(RunPlanBlocker {
            code: crate::services::service_error::ServiceErrorCode::InvalidTransition,
            reason: RunPlanBlockerReason::Dependency,
            message: "waiting for its dependency to be completed".into(),
        });
    }
    if task.status == TaskStatus::Blocked {
        return Err(RunPlanBlocker {
            code: crate::services::service_error::ServiceErrorCode::InvalidTransition,
            reason: RunPlanBlockerReason::TaskStatus,
            message: "Task is not startable".into(),
        });
    }
    if ctx.existing_run.is_none() {
        if feedback_present {
            return Err(RunPlanBlocker {
                code: crate::services::service_error::ServiceErrorCode::Validation,
                reason: RunPlanBlockerReason::NoRun,
                message: "Feedback requires an existing run".into(),
            });
        }
        return Ok(Decision::Start);
    }
    let Some((_, last_patch)) = ctx.existing_patches.last() else {
        return Err(RunPlanBlocker {
            code: crate::services::service_error::ServiceErrorCode::Corrupt,
            reason: RunPlanBlockerReason::NoRun,
            message: "Existing run has no patch records".into(),
        });
    };
    match last_patch.status {
        files::PatchStatus::Running => Err(RunPlanBlocker {
            code: crate::services::service_error::ServiceErrorCode::RunActive,
            reason: RunPlanBlockerReason::Running,
            message: "A patch for this task is already running".into(),
        }),
        files::PatchStatus::Pending => Err(RunPlanBlocker {
            code: crate::services::service_error::ServiceErrorCode::PatchConflict,
            reason: RunPlanBlockerReason::PendingPatch,
            message: format!(
                "Patch {} is pending; keep or discard it first",
                last_patch.id
            ),
        }),
        files::PatchStatus::Failed if feedback_present && ctx.last_patch_journaled => {
            Err(RunPlanBlocker {
                code: crate::services::service_error::ServiceErrorCode::PatchConflict,
                reason: RunPlanBlockerReason::JournaledFailure,
                message: format!(
                    "Failed patch {} has a journal; keep or discard it before sending feedback",
                    last_patch.id
                ),
            })
        }
        files::PatchStatus::Failed if !feedback_present => {
            if ctx.last_patch_journaled {
                Ok(Decision::Resume)
            } else {
                Ok(Decision::Retry)
            }
        }
        files::PatchStatus::Failed
        | files::PatchStatus::Applied
        | files::PatchStatus::Discarded => {
            if feedback_present {
                Ok(Decision::AppendFeedback)
            } else if last_patch
                .input
                .as_ref()
                .map_or(true, |input| input.task_hash != ctx.task_hash)
            {
                Ok(Decision::TaskChanged)
            } else {
                Err(RunPlanBlocker {
                    code: crate::services::service_error::ServiceErrorCode::Validation,
                    reason: RunPlanBlockerReason::Unchanged,
                    message:
                        "nothing changed since the last response: send feedback or edit the task"
                            .into(),
                })
            }
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TaskHashPayload<'a> {
    title: &'a str,
    description: Option<&'a str>,
    acceptance_criteria: Option<&'a str>,
    anchors: Vec<&'a crate::types::task::FileAnchor>,
    linked_note_ids: Vec<&'a str>,
    sub_tasks: Vec<TaskHashSubTask<'a>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TaskHashSubTask<'a> {
    id: &'a str,
    title: &'a str,
    description: Option<&'a str>,
}

pub fn task_hash(task: &crate::types::task::TaskItem) -> Result<String, serde_json::Error> {
    let mut anchors = task
        .anchors
        .as_deref()
        .unwrap_or_default()
        .iter()
        .collect::<Vec<_>>();
    anchors.sort_by(|left, right| anchor_sort_key(left).cmp(&anchor_sort_key(right)));
    let mut linked_note_ids = task
        .linked_note_ids
        .as_deref()
        .unwrap_or_default()
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>();
    linked_note_ids.sort_unstable();
    let payload = TaskHashPayload {
        title: &task.title,
        description: task.description.as_deref(),
        acceptance_criteria: task.acceptance_criteria.as_deref(),
        anchors,
        linked_note_ids,
        sub_tasks: task
            .sub_tasks
            .as_deref()
            .unwrap_or_default()
            .iter()
            .map(|subtask| TaskHashSubTask {
                id: &subtask.id,
                title: &subtask.title,
                description: subtask.description.as_deref(),
            })
            .collect(),
    };
    Ok(format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&payload)?)
    ))
}

fn anchor_sort_key(
    anchor: &crate::types::task::FileAnchor,
) -> (&'static str, &str, Option<&str>, Option<u32>) {
    let kind = match anchor.kind {
        crate::types::task::FileAnchorKind::File => "file",
        crate::types::task::FileAnchorKind::Function => "function",
        crate::types::task::FileAnchorKind::Ast => "ast",
    };
    (
        kind,
        &anchor.path,
        anchor.label.as_deref(),
        anchor.line_number,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::task::{FileAnchor, FileAnchorKind, SubTask, TaskStatus};

    fn task_for_hash() -> crate::types::task::TaskItem {
        let mut task = crate::types::task::TaskItem::new("hash title");
        task.description = Some("description".into());
        task.acceptance_criteria = Some("criteria".into());
        task.anchors = Some(vec![
            FileAnchor {
                kind: FileAnchorKind::Function,
                path: "src/lib.rs".into(),
                label: Some("first".into()),
                line_number: Some(12),
            },
            FileAnchor {
                kind: FileAnchorKind::File,
                path: "src/main.rs".into(),
                label: None,
                line_number: None,
            },
        ]);
        task.linked_note_ids = Some(vec!["note-b".into(), "note-a".into()]);
        task
    }

    #[test]
    fn task_hash_sorts_anchors_and_linked_notes() {
        let task = task_for_hash();
        let mut reordered = task.clone();
        reordered.anchors.as_mut().unwrap().reverse();
        reordered.linked_note_ids.as_mut().unwrap().reverse();

        assert_eq!(task_hash(&task).unwrap(), task_hash(&reordered).unwrap());
    }

    #[test]
    fn task_hash_changes_for_each_hashed_field_and_ignores_other_task_state() {
        let task = task_for_hash();
        let original = task_hash(&task).unwrap();

        let mut changed_title = task.clone();
        changed_title.title.push('!');
        assert_ne!(original, task_hash(&changed_title).unwrap());

        let mut changed_description = task.clone();
        changed_description.description.as_mut().unwrap().push('!');
        assert_ne!(original, task_hash(&changed_description).unwrap());

        let mut changed_criteria = task.clone();
        changed_criteria
            .acceptance_criteria
            .as_mut()
            .unwrap()
            .push('!');
        assert_ne!(original, task_hash(&changed_criteria).unwrap());

        let mut changed_anchor = task.clone();
        changed_anchor.anchors.as_mut().unwrap()[0].path.push('!');
        assert_ne!(original, task_hash(&changed_anchor).unwrap());

        let mut changed_link = task.clone();
        changed_link.linked_note_ids.as_mut().unwrap()[0].push('!');
        assert_ne!(original, task_hash(&changed_link).unwrap());

        let mut with_subtask = task.clone();
        with_subtask.sub_tasks = Some(vec![SubTask::new("step")]);
        let with_subtask_hash = task_hash(&with_subtask).unwrap();
        assert_ne!(original, with_subtask_hash);

        let mut changed_task_status = with_subtask.clone();
        changed_task_status.status = TaskStatus::Running;
        assert_eq!(with_subtask_hash, task_hash(&changed_task_status).unwrap());

        let mut changed_subtask_status = with_subtask.clone();
        changed_subtask_status.sub_tasks.as_mut().unwrap()[0].status = TaskStatus::Failed;
        assert_eq!(
            with_subtask_hash,
            task_hash(&changed_subtask_status).unwrap()
        );

        let mut removed = with_subtask.clone();
        removed.sub_tasks = None;
        assert_ne!(with_subtask_hash, task_hash(&removed).unwrap());

        let mut reordered = with_subtask.clone();
        reordered
            .sub_tasks
            .as_mut()
            .unwrap()
            .push(SubTask::new("second"));
        let reordered_hash = task_hash(&reordered).unwrap();
        reordered.sub_tasks.as_mut().unwrap().reverse();
        assert_ne!(reordered_hash, task_hash(&reordered).unwrap());

        let mut changed_subtask_title = with_subtask.clone();
        changed_subtask_title.sub_tasks.as_mut().unwrap()[0]
            .title
            .push('!');
        assert_ne!(
            with_subtask_hash,
            task_hash(&changed_subtask_title).unwrap()
        );

        let mut changed_subtask_description = with_subtask;
        changed_subtask_description.sub_tasks.as_mut().unwrap()[0].description =
            Some("description".into());
        assert_ne!(
            with_subtask_hash,
            task_hash(&changed_subtask_description).unwrap()
        );
    }
}
