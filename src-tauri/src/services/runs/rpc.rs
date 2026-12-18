use crate::{
    services::{
        models::{ChatMessage, ModelBroker, ModelCompletion},
        project::ProjectServices,
        runs::files::{self, PatchEdit},
        service_error::{
            now_ms, Actor, ChangeEvent, EventSink, RunOutcome, ServiceError, ServiceErrorCode,
        },
        task_service::{NewSubTask, NewTask},
    },
    types::{
        note::NoteItem,
        proposal::{
            BatchTaskItem, Presentation, ProposalKind, ProposalPayload, ProposalStatus,
            SubtasksPayload, TasksPayload,
        },
        task::{TaskItem, TaskStatus},
    },
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::Instant,
};

const MAX_LINE_BYTES: usize = 1024 * 1024;
const MAX_TRACE_BYTES: u64 = 5 * 1024 * 1024;
const MAX_RUN_STEPS: usize = 200;
const MAX_STEP_SUMMARY_CHARS: usize = 50_000;
const MAX_STEP_REASON_CHARS: usize = 500;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ProposeBatchParams {
    items: Vec<BatchTaskItem>,
    source_task_id: Option<String>,
    presentation: Option<Presentation>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ProposeSubtasksParams {
    task_id: String,
    items: Vec<NewSubTask>,
    presentation: Option<Presentation>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct FilesReadParams {
    path: String,
    max_bytes: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct FilesListParams {
    #[serde(default)]
    path: String,
    max_entries: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PatchProposeParams {
    title: String,
    summary: Option<String>,
    edits: Vec<PatchEdit>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RunPatchesParams {
    #[serde(default)]
    after: Option<usize>,
    #[serde(default)]
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RunSetSummaryParams {
    text: String,
    up_to_patch: usize,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PatchThinkingParams {
    text: String,
}

fn run_patches(ctx: &RpcContext, params: RunPatchesParams) -> Result<Value, Value> {
    let after = params.after.unwrap_or(0);
    let limit = params.limit.unwrap_or(20);
    if !(1..=50).contains(&limit) {
        return Err(domain_error(ServiceError::validation(
            "run.patches limit must be between 1 and 50",
        )));
    }
    let records = files::patch_records(&ctx.project, &ctx.run_id).map_err(domain_error)?;
    let current = records
        .iter()
        .find(|(_, patch)| patch.status == files::PatchStatus::Running)
        .map(|(index, _)| *index)
        .ok_or_else(|| {
            domain_error(ServiceError::new(
                ServiceErrorCode::InvalidTransition,
                "Run has no current running patch",
            ))
        })?;
    let candidates = records
        .iter()
        .filter(|(index, _)| *index > after && *index < current)
        .collect::<Vec<_>>();
    let more = candidates.len() > limit;
    let patches = candidates
        .into_iter()
        .take(limit)
        .map(|(index, patch)| {
            json!({
                "index": index,
                "status": patch.status,
                "attempt": patch.attempt,
                "input": patch.input,
                "result": patch.result,
                "files": patch_file_views(&patch.files),
                "steps": patch_step_views(&patch.steps),
                "createdAt": patch.created_at,
                "finishedAt": patch.finished_at,
            })
        })
        .collect::<Vec<_>>();
    Ok(json!({"patches":patches,"more":more}))
}

fn patch_file_views(files: &[files::PatchFile]) -> Value {
    json!(files
        .iter()
        .map(|file| json!({"path":file.path,"op":file.op}))
        .collect::<Vec<_>>())
}

fn patch_step_views(steps: &[files::PatchStep]) -> Value {
    json!(steps
        .iter()
        .map(|step| json!({
            "subtaskId":step.subtask_id,
            "result":step.result,
            "files":step_file_views(&step.files)
        }))
        .collect::<Vec<_>>())
}

fn step_file_views(files: &[files::PatchStepFile]) -> Value {
    json!(files
        .iter()
        .map(|file| json!({"path":file.path,"op":file.op}))
        .collect::<Vec<_>>())
}

fn run_set_summary(ctx: &RpcContext, params: RunSetSummaryParams) -> Result<Value, Value> {
    if params.text.len() > super::MAX_CONVERSATION_SUMMARY_BYTES {
        return Err(domain_error(ServiceError::validation(
            "Conversation summary text exceeds 100,000 bytes",
        )));
    }
    let records = files::patch_records(&ctx.project, &ctx.run_id).map_err(domain_error)?;
    let current = records
        .iter()
        .find(|(_, patch)| patch.status == files::PatchStatus::Running)
        .map(|(index, _)| *index)
        .ok_or_else(|| {
            domain_error(ServiceError::new(
                ServiceErrorCode::InvalidTransition,
                "Run has no current running patch",
            ))
        })?;
    if params.up_to_patch == 0
        || params.up_to_patch >= current
        || !records
            .iter()
            .any(|(index, _)| *index == params.up_to_patch)
    {
        return Err(domain_error(ServiceError::validation(
            "upToPatch must name an existing patch strictly below the current patch",
        )));
    }
    let mut record = ctx
        .record
        .lock()
        .map_err(|error| invalid_params(error.to_string()))?;
    record.conversation_summary = Some(super::ConversationSummary {
        text: params.text,
        up_to_patch: params.up_to_patch,
        updated_at: now_ms(),
    });
    super::write_run_record(&ctx.run_directory, &record).map_err(domain_error)?;
    Ok(json!({}))
}

#[derive(Debug, Default)]
pub struct LineBuffer {
    bytes: Vec<u8>,
    dropping_oversize: bool,
}

pub fn split_lines(buffer: &mut LineBuffer, chunk: &[u8]) -> Vec<Result<String, Value>> {
    let mut lines = Vec::new();
    for byte in chunk {
        if *byte == b'\n' {
            if buffer.dropping_oversize {
                buffer.dropping_oversize = false;
                buffer.bytes.clear();
                continue;
            }
            if buffer.bytes.last() == Some(&b'\r') {
                buffer.bytes.pop();
            }
            match String::from_utf8(std::mem::take(&mut buffer.bytes)) {
                Ok(line) => lines.push(Ok(line)),
                Err(_) => lines.push(Err(error_response(
                    Value::Null,
                    -32600,
                    "Invalid UTF-8 request",
                    None,
                ))),
            }
            continue;
        }
        if buffer.dropping_oversize {
            continue;
        }
        buffer.bytes.push(*byte);
        if buffer.bytes.len() > MAX_LINE_BYTES {
            buffer.bytes.clear();
            buffer.dropping_oversize = true;
            lines.push(Err(error_response(
                Value::Null,
                -32600,
                "Request line exceeds 1 MB",
                None,
            )));
        }
    }
    lines
}

#[derive(Debug, Clone)]
pub struct RpcRequest {
    pub id: Value,
    pub method: String,
    pub params: Value,
}

pub fn parse_request(line: &str) -> Result<RpcRequest, Value> {
    let value: Value = serde_json::from_str(line)
        .map_err(|_| error_response(Value::Null, -32700, "Parse error", None))?;
    let Some(object) = value.as_object() else {
        return Err(error_response(Value::Null, -32600, "Invalid Request", None));
    };
    let id = object.get("id").cloned().unwrap_or(Value::Null);
    if object.get("jsonrpc").and_then(Value::as_str) != Some("2.0")
        || !object.get("method").is_some_and(Value::is_string)
    {
        return Err(error_response(id, -32600, "Invalid Request", None));
    }
    if object
        .get("id")
        .is_some_and(|id| !(id.is_string() || id.is_number() || id.is_null()))
    {
        return Err(error_response(id, -32600, "Invalid Request", None));
    }
    let params = object.get("params").cloned().unwrap_or_else(|| json!({}));
    if !params.is_object() {
        return Err(error_response(id, -32600, "Invalid Request", None));
    }
    Ok(RpcRequest {
        id,
        method: object["method"].as_str().unwrap().to_owned(),
        params,
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FinishRequest {
    pub outcome: RunOutcome,
    pub summary: Option<String>,
    pub reason: Option<String>,
}

pub struct RpcContext {
    pub run_id: String,
    pub task_id: Option<String>,
    pub workflow: String,
    pub project: Arc<ProjectServices>,
    pub finish: Arc<Mutex<Option<FinishRequest>>>,
    pub record: Arc<Mutex<super::RunRecord>>,
    pub run_directory: PathBuf,
    pub sink: Arc<dyn EventSink>,
    pub version_mismatch: Arc<AtomicBool>,
    pub trace_path: PathBuf,
    pub trace_bytes: AtomicU64,
    pub models: Arc<ModelBroker>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ModelCompleteParams {
    model: Option<String>,
    messages: Vec<ChatMessage>,
    max_tokens: Option<u64>,
    temperature: Option<f64>,
    stop: Option<Value>,
    #[serde(default, rename = "json")]
    json_mode: bool,
    #[serde(default)]
    stream_progress: bool,
}

pub fn dispatch(ctx: &RpcContext, request: RpcRequest) -> Value {
    dispatch_with_progress(ctx, request, &|_| {})
}

fn dispatch_with_progress(
    ctx: &RpcContext,
    request: RpcRequest,
    progress_sink: &dyn Fn(Value),
) -> Value {
    let id = request.id.clone();
    let response = match request.method.as_str() {
        "hello" => dispatch_hello(ctx, &request.params),
        "files.read" => serde_json::from_value::<FilesReadParams>(request.params.clone())
            .map_err(|error| invalid_params(error.to_string()))
            .and_then(|params| {
                files::read_file(&ctx.project.root, &params.path, params.max_bytes)
                    .and_then(|result| serde_json::to_value(result).map_err(|error| {
                        ServiceError::new(ServiceErrorCode::Io, error.to_string())
                    }))
                    .map_err(domain_error)
            }),
        "files.list" => serde_json::from_value::<FilesListParams>(request.params.clone())
            .map_err(|error| invalid_params(error.to_string()))
            .and_then(|params| {
                files::list_files(&ctx.project.root, &params.path, params.max_entries)
                    .and_then(|result| serde_json::to_value(result).map_err(|error| {
                        ServiceError::new(ServiceErrorCode::Io, error.to_string())
                    }))
                    .map_err(domain_error)
            }),
        "patch.propose" => serde_json::from_value::<PatchProposeParams>(request.params.clone())
            .map_err(|error| invalid_params(error.to_string()))
            .and_then(|params| {
                let patch = files::propose_patch_for_owner(
                    &ctx.project,
                    &ctx.run_id,
                    ctx.task_id.as_deref(),
                    &ctx.run_directory,
                    params.edits,
                    &params.title,
                    params.summary,
                    ctx.sink.as_ref(),
                )
                .map_err(domain_error)?;
                Ok(json!({
                    "patchId": patch.id,
                    "files": patch.files.iter().map(|file| json!({"path":file.path,"op":file.op})).collect::<Vec<_>>()
                }))
            }),
        "models.list" => empty_params(&request.params).map(|()| json!(ctx.models.list())),
        "models.complete" => serde_json::from_value::<ModelCompleteParams>(request.params.clone())
            .map_err(|error| invalid_params(error.to_string()))
            .and_then(|params| {
                if let Some(stop) = params.stop.as_ref() {
                    let valid_stop = stop.is_string()
                        || stop
                            .as_array()
                            .is_some_and(|items| items.iter().all(Value::is_string));
                    if !valid_stop {
                        return Err(invalid_params(
                            "'stop' must be a string or an array of strings",
                        ));
                    }
                }
                let completion = if params.stream_progress {
                    let mut publish = |text: &str| {
                        progress_sink(json!({
                            "jsonrpc":"2.0",
                            "method":"models.progress",
                            "params":{"requestId":id,"text":text}
                        }));
                    };
                    ctx.models.complete_with_progress(
                        params.model.as_deref(),
                        &params.messages,
                        params.max_tokens,
                        params.temperature,
                        params.stop,
                        params.json_mode,
                        Some(&mut publish),
                    )
                } else {
                    ctx.models.complete(
                        params.model.as_deref(),
                        &params.messages,
                        params.max_tokens,
                        params.temperature,
                        params.stop,
                        params.json_mode,
                    )
                };
                completion
                    .and_then(serialize_model_completion)
                    .map_err(domain_error)
            }),
        "run.context" => empty_params(&request.params).and_then(|()| {
            let task = ctx.task_id.as_deref().map(|id| ctx.project.tasks.get(id)).transpose().map_err(domain_error)?;
            let subtasks = task.as_ref().and_then(|task| task.sub_tasks.clone()).unwrap_or_default();
            let done = subtasks
                .iter()
                .filter(|item| {
                    matches!(item.status, TaskStatus::NeedsReview | TaskStatus::Completed)
                })
                .count();
            let pending = subtasks
                .iter()
                .filter(|item| {
                    !matches!(item.status, TaskStatus::NeedsReview | TaskStatus::Completed)
                })
                .map(|item| json!({"id":item.id,"title":item.title,"status":item.status}))
                .collect::<Vec<_>>();
            let patches = files::patch_records(&ctx.project, &ctx.run_id).map_err(domain_error)?;
            let (patch_index, patch) = patches
                .iter()
                .find(|(_, patch)| patch.status == files::PatchStatus::Running)
                .ok_or_else(|| domain_error(ServiceError::new(
                    ServiceErrorCode::InvalidTransition,
                    "Run has no current running patch",
                )))?;
            let input = patch.input.clone().unwrap_or(files::PatchInput {
                kind: files::PatchInputKind::Task,
                text: String::new(),
                attachments: Vec::new(),
                task_rev: task.as_ref().map_or(0, |task| task.rev),
                task_hash: String::new(),
            });
            let resumed = patch.attempt > 1
                && files::patch_has_journal(&ctx.project, &ctx.run_id, &patch.id)
                    .map_err(domain_error)?;
            let summary = ctx.record.lock()
                .map_err(|error| invalid_params(error.to_string()))?
                .conversation_summary
                .clone();
            let mut result = json!({
                "runId":ctx.run_id,
                "taskId":ctx.task_id,
                "workflow":ctx.workflow,
                "attempt":patch.attempt,
                "patch":{
                    "index":patch_index,
                    "input":input,
                    "resumed":resumed,
                    "files":patch_file_views(&patch.files),
                    "steps":patch_step_views(&patch.steps),
                },
                "patchCount":patches.len(),
                "resume":{"total":subtasks.len(),"done":done,"pending":pending}
            });
            if let Some(summary) = summary {
                result["summary"] = serde_json::to_value(summary).map_err(|error| {
                    domain_error(ServiceError::new(ServiceErrorCode::Io, error.to_string()))
                })?;
            }
            Ok(result)
        }),
        "run.patches" => serde_json::from_value::<RunPatchesParams>(request.params.clone())
            .map_err(|error| invalid_params(error.to_string()))
            .and_then(|params| run_patches(ctx, params)),
        "run.set_summary" => serde_json::from_value::<RunSetSummaryParams>(request.params.clone())
            .map_err(|error| invalid_params(error.to_string()))
            .and_then(|params| run_set_summary(ctx, params)),
        "patch.thinking" => serde_json::from_value::<PatchThinkingParams>(request.params.clone())
            .map_err(|error| invalid_params(error.to_string()))
            .and_then(|params| {
                files::append_patch_thinking(&ctx.project, &ctx.run_id, &params.text)
                    .map_err(domain_error)
                    .map(|()| json!({}))
            }),
        "step.start" => {
            parse_step_start(&request.params).and_then(|subtask_id| start_step(ctx, subtask_id))
        }
        "step.finish" => {
            parse_step_finish(&request.params).and_then(|(subtask_id, outcome, summary, reason)| {
                finish_step(ctx, subtask_id, outcome, summary, reason)
            })
        }
        "tasks.get" => required_string(&request.params, "id").and_then(|task_id| {
            ctx.project
                .tasks
                .get(task_id)
                .and_then(serialize_task)
                .map_err(domain_error)
        }),
        "tasks.list" => empty_params(&request.params).and_then(|()| {
            ctx.project
                .tasks
                .list()
                .map(|report| serde_json::to_value(report.records).unwrap_or(Value::Null))
                .map_err(domain_error)
        }),
        "tasks.propose" => {
            parse_propose_task(&request.params).and_then(|(payload, presentation)| {
                let context = proposal_run_context(ctx);
                ctx.project
                    .proposals
                    .create_proposal(
                        Actor::Script,
                        &context,
                        ProposalKind::Task,
                        ProposalPayload::Task(payload),
                        presentation,
                    )
                    .map(|proposal| json!({"proposalId":proposal.id}))
                    .map_err(domain_error)
            })
        }
        "tasks.propose_batch" => {
            serde_json::from_value::<ProposeBatchParams>(request.params.clone())
                .map_err(|error| invalid_params(error.to_string()))
                .and_then(|params| {
                    ctx.project
                        .proposals
                        .create_proposal(
                            Actor::Script,
                            &proposal_run_context(ctx),
                            ProposalKind::Tasks,
                            ProposalPayload::Tasks(TasksPayload {
                                source_task_id: params.source_task_id,
                                items: params.items,
                            }),
                            params.presentation.unwrap_or_default(),
                        )
                        .map(|proposal| json!({"proposalId":proposal.id}))
                        .map_err(domain_error)
                })
        }
        "tasks.propose_subtasks" => {
            serde_json::from_value::<ProposeSubtasksParams>(request.params.clone())
                .map_err(|error| invalid_params(error.to_string()))
                .and_then(|params| {
                    ctx.project
                        .proposals
                        .create_proposal(
                            Actor::Script,
                            &proposal_run_context(ctx),
                            ProposalKind::Subtasks,
                            ProposalPayload::Subtasks(SubtasksPayload {
                                task_id: params.task_id,
                                items: params.items,
                            }),
                            params.presentation.unwrap_or_default(),
                        )
                        .map(|proposal| json!({"proposalId":proposal.id}))
                        .map_err(domain_error)
                })
        }
        "proposals.list" => empty_params(&request.params).and_then(|()| {
            ctx.project
                .proposals
                .list()
                .map(|report| {
                    json!(report
                        .records
                        .into_iter()
                        .map(|proposal| {
                            let status = match proposal.status {
                                ProposalStatus::Pending => "pending",
                                ProposalStatus::Accepted => "accepted",
                                ProposalStatus::Rejected => "rejected",
                            };
                            json!({
                                "id":proposal.id,
                                "title":proposal.payload.title(),
                                "status":status
                            })
                        })
                        .collect::<Vec<_>>())
                })
                .map_err(domain_error)
        }),
        "notes.get" => required_string(&request.params, "id").and_then(|note_id| {
            ctx.project
                .notes
                .get(note_id)
                .and_then(serialize_note)
                .map_err(domain_error)
        }),
        "notes.for_task" => required_string(&request.params, "taskId").and_then(|task_id| {
            ctx.project
                .tasks
                .get(task_id)
                .and_then(|task| notes_for_task(&ctx.project, task))
                .map_err(domain_error)
        }),
        "run.finish" => parse_finish(&request.params).and_then(|finish| {
            let mut stored = ctx
                .finish
                .lock()
                .map_err(|error| invalid_params(error.to_string()))?;
            if stored.is_some() {
                return Err(domain_error(ServiceError::validation(
                    "run.finish has already been called",
                )));
            }
            *stored = Some(finish);
            Ok(Value::Null)
        }),
        _ => return error_response(id, -32601, "Method not found", None),
    };
    match response {
        Ok(result) => json!({"jsonrpc":"2.0","id":id,"result":result}),
        Err(mut error) => {
            error["id"] = id;
            error
        }
    }
}

fn parse_step_start(params: &Value) -> Result<String, Value> {
    let object = params
        .as_object()
        .filter(|object| object.len() == 1 && object.contains_key("subtaskId"))
        .ok_or_else(|| invalid_params("step.start requires only 'subtaskId'"))?;
    object["subtaskId"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| invalid_params("'subtaskId' must be a string"))
}

fn parse_step_finish(
    params: &Value,
) -> Result<(String, TaskStatus, Option<String>, Option<String>), Value> {
    let object = params
        .as_object()
        .ok_or_else(|| invalid_params("params must be an object"))?;
    if object
        .keys()
        .any(|key| !matches!(key.as_str(), "subtaskId" | "outcome" | "summary" | "reason"))
    {
        return Err(invalid_params("step.finish has an unknown parameter"));
    }
    let subtask_id = object
        .get("subtaskId")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid_params("'subtaskId' must be a string"))?
        .to_owned();
    let outcome = match object.get("outcome").and_then(Value::as_str) {
        Some("needs_review") => TaskStatus::NeedsReview,
        Some("failed") => TaskStatus::Failed,
        Some(_) => {
            return Err(domain_error(ServiceError::new(
                ServiceErrorCode::Forbidden,
                "Scripts may finish steps only as needs_review or failed",
            )))
        }
        None => return Err(invalid_params("'outcome' must be a string")),
    };
    let optional_string = |key: &str| -> Result<Option<String>, Value> {
        match object.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(value)) => Ok(Some(value.clone())),
            Some(_) => Err(invalid_params(format!("'{key}' must be a string or null"))),
        }
    };
    let summary = optional_string("summary")?;
    let reason = optional_string("reason")?;
    if summary
        .as_ref()
        .is_some_and(|value| value.chars().count() > MAX_STEP_SUMMARY_CHARS)
    {
        return Err(domain_error(ServiceError::validation(
            "summary must be at most 50000 characters",
        )));
    }
    if reason
        .as_ref()
        .is_some_and(|value| value.chars().count() > MAX_STEP_REASON_CHARS)
    {
        return Err(domain_error(ServiceError::validation(
            "reason must be at most 500 characters",
        )));
    }
    Ok((subtask_id, outcome, summary, reason))
}

fn require_task(ctx: &RpcContext) -> Result<&str, Value> {
    ctx.task_id.as_deref().ok_or_else(|| {
        domain_error(ServiceError::new(
            ServiceErrorCode::InvalidTransition,
            "This execution has no task",
        ))
    })
}

fn start_step(ctx: &RpcContext, subtask_id: String) -> Result<Value, Value> {
    let task_id = require_task(ctx)?;
    let mut record = ctx.record.lock().map_err(|error| {
        domain_error(ServiceError::new(ServiceErrorCode::Io, error.to_string()))
    })?;
    let task = ctx.project.tasks.get(task_id).map_err(domain_error)?;
    let subtask = task
        .sub_tasks
        .as_ref()
        .and_then(|items| items.iter().find(|item| item.id == subtask_id))
        .ok_or_else(|| {
            domain_error(ServiceError::new(
                ServiceErrorCode::NotFound,
                format!("subtaskId: subtask {subtask_id} not found in this run's task"),
            ))
        })?;
    if record.steps.iter().any(|step| step.ended_at.is_none()) {
        return Err(domain_error(ServiceError::validation(
            "finish the current step first",
        )));
    }
    if record.steps.len() >= MAX_RUN_STEPS {
        return Err(domain_error(ServiceError::validation(
            "steps may contain at most 200 entries",
        )));
    }
    if subtask.status == TaskStatus::Completed {
        return Err(domain_error(ServiceError::new(
            ServiceErrorCode::InvalidTransition,
            "A completed subtask cannot be restarted",
        )));
    }
    if !matches!(
        subtask.status,
        TaskStatus::Ready | TaskStatus::Failed | TaskStatus::NeedsReview
    ) {
        return Err(domain_error(ServiceError::new(
            ServiceErrorCode::InvalidTransition,
            "Subtask is not startable",
        )));
    }

    ctx.project
        .tasks
        .set_subtask_status(task_id, &subtask_id, TaskStatus::Running, Actor::Script)
        .map_err(domain_error)?;
    record.steps.push(super::RunStep {
        subtask_id: subtask_id.clone(),
        started_at: now_ms(),
        ended_at: None,
        outcome: None,
        summary: None,
        reason: None,
    });
    super::write_run_record(&ctx.run_directory, &record).map_err(|error| {
        domain_error(ServiceError::new(ServiceErrorCode::Io, error.to_string()))
    })?;
    files::start_patch_step(
        &ctx.project,
        &ctx.run_id,
        &subtask_id,
        now_ms(),
        ctx.sink.as_ref(),
    )
    .map_err(domain_error)?;
    ctx.sink.emit(ChangeEvent::RunStep {
        run_id: ctx.run_id.clone(),
        task_id: task_id.to_owned(),
        subtask_id,
        status: TaskStatus::Running,
        summary: None,
        reason: None,
    });
    Ok(Value::Null)
}

fn finish_step(
    ctx: &RpcContext,
    subtask_id: String,
    outcome: TaskStatus,
    summary: Option<String>,
    reason: Option<String>,
) -> Result<Value, Value> {
    let task_id = require_task(ctx)?;
    let mut record = ctx.record.lock().map_err(|error| {
        domain_error(ServiceError::new(ServiceErrorCode::Io, error.to_string()))
    })?;
    let step = record
        .steps
        .iter()
        .rposition(|step| step.ended_at.is_none())
        .ok_or_else(|| domain_error(ServiceError::validation("there is no open step to finish")))?;
    if record.steps[step].subtask_id != subtask_id {
        return Err(domain_error(ServiceError::validation(
            "subtaskId does not match the open step",
        )));
    }
    ctx.project
        .tasks
        .set_subtask_status(task_id, &subtask_id, outcome, Actor::Script)
        .map_err(domain_error)?;
    let entry = &mut record.steps[step];
    entry.ended_at = Some(now_ms());
    entry.outcome = Some(if outcome == TaskStatus::NeedsReview {
        RunOutcome::NeedsReview
    } else {
        RunOutcome::Failed
    });
    entry.summary = summary.clone();
    entry.reason = reason.clone();
    super::write_run_record(&ctx.run_directory, &record).map_err(|error| {
        domain_error(ServiceError::new(ServiceErrorCode::Io, error.to_string()))
    })?;
    files::finish_patch_step(
        &ctx.project,
        &ctx.run_id,
        &subtask_id,
        if outcome == TaskStatus::NeedsReview {
            RunOutcome::NeedsReview
        } else {
            RunOutcome::Failed
        },
        summary.clone(),
        reason.clone(),
        now_ms(),
        ctx.sink.as_ref(),
    )
    .map_err(domain_error)?;
    ctx.sink.emit(ChangeEvent::RunStep {
        run_id: ctx.run_id.clone(),
        task_id: task_id.to_owned(),
        subtask_id,
        status: outcome,
        summary,
        reason,
    });
    Ok(Value::Null)
}

fn proposal_run_context(ctx: &RpcContext) -> super::RunContext {
    super::RunContext {
        run_id: ctx.run_id.clone(),
        task_id: ctx.task_id.clone(),
        workflow: ctx.workflow.clone(),
    }
}

fn parse_propose_task(params: &Value) -> Result<(NewTask, Presentation), Value> {
    let mut task_params = params.clone();
    let presentation = match task_params
        .as_object_mut()
        .and_then(|object| object.remove("presentation"))
    {
        Some(Value::Null) | None => Presentation::Notify,
        Some(value) => {
            serde_json::from_value(value).map_err(|error| invalid_params(error.to_string()))?
        }
    };
    serde_json::from_value::<NewTask>(task_params)
        .map(|payload| (payload, presentation))
        .map_err(|error| invalid_params(error.to_string()))
}

fn dispatch_hello(ctx: &RpcContext, params: &Value) -> Result<Value, Value> {
    let version = params
        .as_object()
        .filter(|object| object.len() == 1)
        .and_then(|object| object.get("apiVersion"))
        .and_then(Value::as_u64)
        .ok_or_else(|| invalid_params("hello requires an integer apiVersion"))?;
    if version != 1 {
        ctx.version_mismatch.store(true, Ordering::SeqCst);
        return Err(invalid_params("SDK API version mismatch"));
    }
    Ok(json!({"apiVersion":1}))
}

fn required_string<'a>(params: &'a Value, key: &str) -> Result<&'a str, Value> {
    let object = params
        .as_object()
        .ok_or_else(|| invalid_params("params must be an object"))?;
    if object.len() != 1 {
        return Err(invalid_params(format!(
            "expected only the '{key}' parameter"
        )));
    }
    object
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| invalid_params(format!("'{key}' must be a string")))
}

fn empty_params(params: &Value) -> Result<(), Value> {
    if params.as_object().is_some_and(|object| object.is_empty()) {
        Ok(())
    } else {
        Err(invalid_params("method takes no parameters"))
    }
}

fn parse_finish(params: &Value) -> Result<FinishRequest, Value> {
    let object = params
        .as_object()
        .ok_or_else(|| invalid_params("params must be an object"))?;
    if object
        .keys()
        .any(|key| !matches!(key.as_str(), "outcome" | "summary" | "reason"))
    {
        return Err(invalid_params("run.finish has an unknown parameter"));
    }
    let outcome = match object.get("outcome").and_then(Value::as_str) {
        Some("needs_review") => RunOutcome::NeedsReview,
        Some("failed") => RunOutcome::Failed,
        Some(_) => {
            return Err(domain_error(ServiceError::new(
                crate::services::service_error::ServiceErrorCode::Forbidden,
                "Scripts may finish only as needs_review or failed",
            )))
        }
        None => return Err(invalid_params("'outcome' must be a string")),
    };
    let optional_string = |key: &str| -> Result<Option<String>, Value> {
        match object.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(value)) => Ok(Some(value.clone())),
            Some(_) => Err(invalid_params(format!("'{key}' must be a string or null"))),
        }
    };
    Ok(FinishRequest {
        outcome,
        summary: optional_string("summary")?,
        reason: optional_string("reason")?,
    })
}

fn serialize_task(task: TaskItem) -> Result<Value, ServiceError> {
    serde_json::to_value(task).map_err(|error| {
        ServiceError::new(
            crate::services::service_error::ServiceErrorCode::Io,
            error.to_string(),
        )
    })
}

fn serialize_note(note: NoteItem) -> Result<Value, ServiceError> {
    serde_json::to_value(note).map_err(|error| {
        ServiceError::new(
            crate::services::service_error::ServiceErrorCode::Io,
            error.to_string(),
        )
    })
}

fn notes_for_task(project: &ProjectServices, task: TaskItem) -> Result<Value, ServiceError> {
    let mut notes = Vec::new();
    for id in task.linked_note_ids.unwrap_or_default() {
        match project.notes.get(&id) {
            Ok(note) => notes.push(note),
            Err(error)
                if error.code == crate::services::service_error::ServiceErrorCode::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    serde_json::to_value(notes).map_err(|error| {
        ServiceError::new(
            crate::services::service_error::ServiceErrorCode::Io,
            error.to_string(),
        )
    })
}

fn domain_error(error: ServiceError) -> Value {
    error_response(
        Value::Null,
        -32000,
        error.message.clone(),
        Some(json!({"code":error.code,"message":error.message})),
    )
}

fn invalid_params(message: impl Into<String>) -> Value {
    error_response(Value::Null, -32602, message, None)
}

fn error_response(id: Value, code: i64, message: impl Into<String>, data: Option<Value>) -> Value {
    let mut error = json!({"code":code,"message":message.into()});
    if let Some(data) = data {
        error["data"] = data;
    }
    json!({"jsonrpc":"2.0","id":id,"error":error})
}

pub fn handle_line(ctx: &RpcContext, line: &str) -> Value {
    handle_line_with_progress(ctx, line, &|_| {})
}

pub fn handle_line_with_progress(
    ctx: &RpcContext,
    line: &str,
    progress_sink: &dyn Fn(Value),
) -> Value {
    let started = Instant::now();
    let parsed = parse_request(line);
    let method = parsed.as_ref().ok().map(|request| request.method.clone());
    let model = parsed
        .as_ref()
        .ok()
        .filter(|request| request.method == "models.complete")
        .and_then(|request| {
            request
                .params
                .get("model")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .or_else(|| ctx.models.registry.default_model.clone())
        });
    let model = model.filter(|id| ctx.models.registry.model(id).is_some());
    let response = parsed
        .map(|request| dispatch_with_progress(ctx, request, progress_sink))
        .unwrap_or_else(|error| error);
    append_trace(
        &ctx.trace_path,
        method.as_deref(),
        model.as_deref(),
        &response,
        started.elapsed().as_millis() as u64,
        &ctx.trace_bytes,
    );
    response
}

pub fn is_stream_progress_request(line: &str) -> bool {
    parse_request(line).is_ok_and(|request| {
        request.method == "models.complete"
            && request
                .params
                .get("streamProgress")
                .and_then(Value::as_bool)
                == Some(true)
    })
}

pub fn append_trace(
    path: &Path,
    method: Option<&str>,
    model: Option<&str>,
    response: &Value,
    ms: u64,
    written_bytes: &AtomicU64,
) {
    if let Some(parent) = path.parent() {
        if let Err(error) = fs::create_dir_all(parent) {
            tauri_plugin_log::log::error!("Could not create run trace directory: {error}");
            return;
        }
    }
    let error = response.get("error");
    let mut entry = json!({
        "t":crate::services::service_error::now_ms(),
        "method":method,
        "model":model,
        "ok":error.is_none(),
        "ms":ms
    });
    if let Some(result) = response.get("result") {
        if method == Some("files.read") {
            if let Some(path) = result.get("path") {
                entry["path"] = path.clone();
            }
            if let Some(bytes) = result.get("bytes") {
                entry["bytes"] = bytes.clone();
            }
        } else if method == Some("files.list") {
            if let Some(items) = result.as_array() {
                entry["bytes"] = json!(items
                    .iter()
                    .filter_map(|item| item.get("size").and_then(Value::as_u64))
                    .sum::<u64>());
            }
        } else if method == Some("patch.propose") {
            if let Some(files) = result.get("files") {
                let metadata = files
                    .as_array()
                    .map(|items| {
                        items
                            .iter()
                            .filter_map(|file| {
                                let path = file.get("path")?.as_str()?;
                                let size = file
                                    .get("after")
                                    .and_then(Value::as_str)
                                    .map(str::len)
                                    .unwrap_or(0);
                                Some(json!({"path": path, "bytes": size}))
                            })
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                entry["files"] = json!(metadata);
            }
        }
    }
    if let Some(usage) = response
        .get("result")
        .and_then(|result| result.get("usage"))
    {
        if let Some(prompt_tokens) = usage.get("promptTokens") {
            entry["promptTokens"] = prompt_tokens.clone();
        }
        if let Some(completion_tokens) = usage.get("completionTokens") {
            entry["completionTokens"] = completion_tokens.clone();
        }
    }
    if let Some(error) = error {
        entry["error"] = error.clone();
    }
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    match options.open(path) {
        Ok(mut file) => {
            let size = written_bytes.load(Ordering::SeqCst);
            if size >= MAX_TRACE_BYTES {
                return;
            }
            let mut line = match serde_json::to_vec(&entry) {
                Ok(line) => line,
                Err(error) => {
                    tauri_plugin_log::log::error!("Could not encode run trace entry: {error}");
                    return;
                }
            };
            line.push(b'\n');
            if line.len() as u64 > MAX_TRACE_BYTES - size {
                return;
            }
            let file_size_before = match file.metadata() {
                Ok(metadata) => metadata.len(),
                Err(error) => {
                    tauri_plugin_log::log::error!("Could not inspect run trace size: {error}");
                    return;
                }
            };
            match file.write_all(&line) {
                Ok(()) => {
                    written_bytes.fetch_add(line.len() as u64, Ordering::SeqCst);
                }
                Err(error) => {
                    tauri_plugin_log::log::error!("Could not append run trace: {error}");
                    match file.metadata() {
                        Ok(metadata) => {
                            written_bytes.fetch_add(
                                metadata.len().saturating_sub(file_size_before),
                                Ordering::SeqCst,
                            );
                        }
                        Err(error) => {
                            tauri_plugin_log::log::error!(
                                "Could not inspect partially written run trace: {error}"
                            );
                            written_bytes.store(MAX_TRACE_BYTES, Ordering::SeqCst);
                        }
                    };
                }
            }
        }
        Err(error) => tauri_plugin_log::log::error!("Could not open run trace: {error}"),
    }
}

fn serialize_model_completion(completion: ModelCompletion) -> Result<Value, ServiceError> {
    serde_json::to_value(completion)
        .map_err(|error| ServiceError::new(ServiceErrorCode::Io, error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        services::{
            models::{
                ModelBroker, ModelCallControl, ModelEntry, OpenAiCompatible, Registry,
                SecretProvider,
            },
            project::ProjectState,
            service_error::{NoopSink, RecordingSink},
        },
        types::{
            note::NoteItem,
            task::{SubTask, TaskItem},
        },
    };
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::TcpListener,
        process::Command,
        sync::Mutex,
        thread,
        time::Duration,
    };
    use tempfile::tempdir;

    fn request(id: u64, method: &str, params: Value) -> RpcRequest {
        RpcRequest {
            id: json!(id),
            method: method.into(),
            params,
        }
    }

    fn context() -> (tempfile::TempDir, RpcContext) {
        let (directory, context, _) = context_with_sink();
        (directory, context)
    }

    fn context_with_sink() -> (tempfile::TempDir, RpcContext, RecordingSink) {
        let directory = tempdir().unwrap();
        let project_state = ProjectState::default();
        let sink = RecordingSink::default();
        project_state.open(directory.path(), sink.clone()).unwrap();
        let run_directory = directory.path().join(".praide/runs/run-id");
        let record = super::super::RunRecord {
            run_id: "run-id".into(),
            task_id: Some("task-id".into()),
            workflow: "hello".into(),
            source: super::super::workflows::WorkflowSource::Project,
            script_hash: "hash".into(),
            started_at: 1,
            ended_at: None,
            outcome: None,
            reason: None,
            summary: None,
            steps: Vec::new(),
            task_snapshot: Default::default(),
            conversation_summary: None,
        };
        super::super::write_run_record(&run_directory, &record).unwrap();
        let context = RpcContext {
            run_id: "run-id".into(),
            task_id: Some("task-id".into()),
            workflow: "hello".into(),
            project: project_state.services().unwrap(),
            finish: Arc::new(Mutex::new(None)),
            record: Arc::new(Mutex::new(record)),
            run_directory: run_directory.clone(),
            sink: Arc::new(sink.clone()),
            version_mismatch: Arc::new(AtomicBool::new(false)),
            trace_path: run_directory.join("trace.jsonl"),
            trace_bytes: AtomicU64::new(0),
            models: Arc::new(ModelBroker::with_default_client(
                Arc::new(Registry::default()),
                Arc::new(ModelCallControl::default()),
                run_directory.clone(),
            )),
        };
        let mut task = TaskItem::new("test task");
        task.id = "task-id".into();
        files::create_running_patch_at(
            &context.project,
            &context.run_id,
            &task,
            1,
            files::PatchInput {
                kind: files::PatchInputKind::Task,
                text: String::new(),
                task_rev: task.rev,
                task_hash: crate::services::runs::plan::task_hash(&task).unwrap(),
                attachments: Vec::new(),
            },
            context.sink.as_ref(),
        )
        .unwrap();
        (directory, context, sink)
    }

    fn context_with_registry(registry: Registry) -> (tempfile::TempDir, RpcContext) {
        let (directory, context, _) = context_with_sink();
        let run_directory = context.run_directory.clone();
        let context = RpcContext {
            models: Arc::new(ModelBroker::with_default_client(
                Arc::new(registry),
                Arc::new(ModelCallControl::default()),
                run_directory,
            )),
            ..context
        };
        (directory, context)
    }

    #[test]
    fn standalone_context_can_propose_a_patch_but_cannot_start_task_steps() {
        let (_directory, mut ctx, _) = context_with_sink();
        ctx.task_id = None;
        ctx.run_id = "standalone-run".into();
        ctx.run_directory = ctx.project.root.join(".praide/runs").join(&ctx.run_id);
        {
            let mut record = ctx.record.lock().unwrap();
            record.run_id = ctx.run_id.clone();
            record.task_id = None;
            record.task_snapshot = Default::default();
        }
        files::create_running_patch_for_owner(
            &ctx.project,
            &ctx.run_id,
            None,
            1,
            files::PatchInput {
                kind: files::PatchInputKind::Message,
                text: "Create a file".into(),
                task_rev: 0,
                task_hash: String::new(),
                attachments: Vec::new(),
            },
            ctx.sink.as_ref(),
        )
        .unwrap();
        let response = dispatch(&ctx, request(1, "run.context", json!({})));
        assert_eq!(response["result"]["taskId"], Value::Null);
        assert_eq!(
            response["result"]["patch"]["input"]["text"],
            "Create a file"
        );
        let response = dispatch(
            &ctx,
            request(
                2,
                "patch.propose",
                json!({
                    "title": "Create file",
                    "edits": [{"op": "write", "path": "standalone.txt", "content": "hello"}]
                }),
            ),
        );
        assert!(response.get("result").is_some(), "{response}");
        assert_eq!(
            fs::read_to_string(ctx.project.root.join("standalone.txt")).unwrap(),
            "hello"
        );
        let patches = files::patch_records(&ctx.project, &ctx.run_id).unwrap();
        assert_eq!(patches[0].1.task_id, None);
        assert!(
            dispatch(&ctx, request(3, "step.start", json!({"subtaskId":"x"})))
                .get("error")
                .is_some()
        );
    }

    #[test]
    fn split_lines_handles_partial_and_multiple_requests() {
        let mut buffer = LineBuffer::default();
        assert!(split_lines(&mut buffer, br#"{"jsonrpc":"2.0","id":1"#).is_empty());
        let lines = split_lines(
            &mut buffer,
            br#","method":"tasks.list","params":{}}
{"jsonrpc":"2.0","id":2,"method":"run.context","params":{}}
"#,
        );
        assert_eq!(lines.len(), 2);
        assert!(lines.iter().all(Result::is_ok));
    }

    #[test]
    fn malformed_json_is_parse_error_and_invalid_requests_are_rejected() {
        let error = parse_request("{").unwrap_err();
        assert_eq!(error["error"]["code"], -32700);
        assert_eq!(parse_request("[]").unwrap_err()["error"]["code"], -32600);
    }

    #[test]
    fn oversize_line_is_reported_and_discarded_until_newline() {
        let mut buffer = LineBuffer::default();
        let mut chunk = vec![b'a'; MAX_LINE_BYTES + 1];
        chunk.extend_from_slice(
            b"junk\n{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tasks.list\",\"params\":{}}\n",
        );
        let lines = split_lines(&mut buffer, &chunk);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].as_ref().unwrap_err()["error"]["code"], -32600);
        assert!(lines[1].is_ok());
    }

    #[test]
    fn trace_append_uses_this_process_allowance_not_existing_file_size() {
        let directory = tempdir().unwrap();
        let trace = directory.path().join("trace.jsonl");
        fs::write(&trace, vec![b'x'; MAX_TRACE_BYTES as usize]).unwrap();
        let written_bytes = AtomicU64::new(0);
        let response = json!({"jsonrpc":"2.0","id":1,"result":null});

        append_trace(
            &trace,
            Some("run.finish"),
            None,
            &response,
            1,
            &written_bytes,
        );

        let contents = fs::read(&trace).unwrap();
        assert_eq!(
            contents.len(),
            MAX_TRACE_BYTES as usize + written_bytes.load(Ordering::SeqCst) as usize
        );
        assert!(contents.ends_with(b"\n"));
        assert!(written_bytes.load(Ordering::SeqCst) > 0);
    }

    #[test]
    fn patch_proposal_trace_contains_paths_and_sizes_without_text() {
        let directory = tempdir().unwrap();
        let trace = directory.path().join("trace.jsonl");
        let response = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "result": {
                "files": [{
                    "path": "src/main.rs",
                    "op": "modify",
                    "baseSha256": "abc",
                    "before": "TOP_SECRET_BEFORE",
                    "after": "TOP_SECRET_AFTER"
                }]
            }
        });
        append_trace(
            &trace,
            Some("patch.propose"),
            None,
            &response,
            2,
            &AtomicU64::new(0),
        );
        let trace_text = fs::read_to_string(&trace).unwrap();
        assert!(trace_text.contains("\"path\":\"src/main.rs\""));
        assert!(trace_text.contains("\"bytes\":16"));
        assert!(!trace_text.contains("TOP_SECRET"));
        assert!(!trace_text.contains("baseSha256"));
        assert!(!trace_text.contains("before"));
    }

    #[test]
    fn permission_manifest_is_exact_and_forbidden_status_is_structured() {
        let (_directory, ctx) = context();
        let allowed = [
            "hello",
            "run.context",
            "step.start",
            "step.finish",
            "tasks.get",
            "tasks.list",
            "tasks.propose",
            "tasks.propose_batch",
            "tasks.propose_subtasks",
            "proposals.list",
            "notes.get",
            "notes.for_task",
            "run.finish",
            "models.list",
            "models.complete",
            "files.read",
            "files.list",
            "patch.propose",
        ];
        for method in allowed {
            let params = if method == "hello" {
                json!({"apiVersion":1})
            } else if method.ends_with(".get") {
                json!({"id":"missing"})
            } else if method == "notes.for_task" {
                json!({"taskId":"missing"})
            } else if method == "tasks.propose" {
                json!({"title":"proposed task"})
            } else if method == "tasks.propose_batch" {
                json!({"items":[{"key":"first","title":"first task"}]})
            } else if method == "tasks.propose_subtasks" {
                json!({"taskId":"missing","items":[{"title":"subtask"}]})
            } else if method == "run.finish" {
                json!({"outcome":"needs_review"})
            } else if method == "step.start" {
                json!({"subtaskId":"missing"})
            } else if method == "step.finish" {
                json!({"subtaskId":"missing","outcome":"failed"})
            } else if method == "models.complete" {
                json!({"messages":[{"role":"user","content":"test"}]})
            } else {
                json!({})
            };
            let response = dispatch(&ctx, request(1, method, params));
            assert_ne!(response["error"]["code"], -32601, "{method}");
        }
        for method in [
            "tasks.update",
            "patch.apply",
            "patch.discard",
            "tasks.create",
            "notes.create",
            "proposals.accept",
            "tasks.set_status",
            "tasks.update",
        ] {
            let response = dispatch(&ctx, request(2, method, json!({})));
            assert_eq!(response["error"]["code"], -32601, "{method}");
        }
        let forbidden = dispatch(
            &ctx,
            request(3, "run.finish", json!({"outcome":"completed"})),
        );
        assert_eq!(forbidden["error"]["code"], -32000);
        assert_eq!(forbidden["error"]["data"]["code"], "Forbidden");
    }

    #[test]
    fn malformed_params_and_unknown_methods_use_standard_errors() {
        let (_directory, ctx) = context();
        assert_eq!(
            dispatch(&ctx, request(1, "tasks.get", json!({})))["error"]["code"],
            -32602
        );
        assert_eq!(
            dispatch(&ctx, request(1, "bogus", json!({})))["error"]["code"],
            -32601
        );
        assert_eq!(
            dispatch(&ctx, request(1, "hello", json!({"apiVersion":2})))["error"]["code"],
            -32602
        );
        assert!(ctx.version_mismatch.load(Ordering::SeqCst));
    }

    #[test]
    fn models_complete_rejects_contexts_that_exceed_the_registered_limit() {
        let registry = Registry {
            models: vec![ModelEntry {
                id: "small".into(),
                model_type: "api".into(),
                context_limit: Some(3),
                provider: None,
                base_url: Some("http://127.0.0.1:1234".into()),
                model_name: Some("small-model".into()),
                api_key_ref: None,
            }],
            default_model: Some("small".into()),
        };
        let (_directory, ctx) = context_with_registry(registry);
        let response = dispatch(
            &ctx,
            request(
                1,
                "models.complete",
                json!({
                    "messages":[{"role":"user","content":"abc"}],
                    "maxTokens":3
                }),
            ),
        );
        assert_eq!(response["error"]["data"]["code"], "ContextTooLarge");
        assert!(response["error"]["message"].as_str().unwrap().contains("4"));
        assert!(response["error"]["message"].as_str().unwrap().contains("3"));
    }

    #[test]
    fn models_list_exposes_no_endpoint_or_api_key_reference() {
        let registry = Registry {
            models: vec![ModelEntry {
                id: "private".into(),
                model_type: "api".into(),
                context_limit: Some(4096),
                provider: Some("custom".into()),
                base_url: Some("https://private.example/v1".into()),
                model_name: Some("remote".into()),
                api_key_ref: Some("model:private".into()),
            }],
            default_model: Some("private".into()),
        };
        let (_directory, ctx) = context_with_registry(registry);
        let response = dispatch(&ctx, request(1, "models.list", json!({})));
        assert_eq!(
            response["result"],
            json!([{"id":"private","contextLimit":4096,"default":true}])
        );
        assert!(!response.to_string().contains("private.example"));
        assert!(!response.to_string().contains("model:private"));
    }

    #[test]
    fn models_complete_trace_and_call_files_never_contain_api_keys() {
        struct TestSecret;

        impl SecretProvider for TestSecret {
            fn get(&self, _reference: &str) -> Result<String, String> {
                Ok("rpc-test-secret".into())
            }
        }

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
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
            let response_body = r#"{"choices":[{"message":{"content":"rpc-test-secret response"},"finish_reason":"stop"}],"usage":{"prompt_tokens":2,"completion_tokens":1}}"#;
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                response_body.len(),
                response_body
            )
            .unwrap();
            String::from_utf8_lossy(&request).into_owned()
        });
        let (directory, mut ctx) = context_with_registry(Registry::default());
        let registry = Arc::new(Registry {
            models: vec![ModelEntry {
                id: "private".into(),
                model_type: "api".into(),
                context_limit: Some(4096),
                provider: Some("custom".into()),
                base_url: Some(format!("http://{address}")),
                model_name: Some("remote".into()),
                api_key_ref: Some("model:private".into()),
            }],
            default_model: Some("private".into()),
        });
        ctx.models = Arc::new(ModelBroker::new(
            registry,
            Arc::new(OpenAiCompatible::new(Arc::new(TestSecret))),
            Arc::new(ModelCallControl::default()),
            ctx.run_directory.clone(),
        ));
        let response = handle_line(
            &ctx,
            r#"{"jsonrpc":"2.0","id":1,"method":"models.complete","params":{"messages":[{"role":"user","content":"rpc-test-secret"}]}}"#,
        );
        let request = server.join().unwrap();
        assert!(request
            .to_ascii_lowercase()
            .contains("authorization: bearer rpc-test-secret"));
        assert!(!response.to_string().contains("rpc-test-secret"));
        assert_eq!(response["result"]["usage"]["promptTokens"], 2);
        let trace = fs::read_to_string(&ctx.trace_path).unwrap();
        let call = fs::read_to_string(ctx.run_directory.join("calls/1.json")).unwrap();
        assert!(!trace.contains("rpc-test-secret"));
        assert!(!call.contains("rpc-test-secret"));
        assert!(trace.contains("\"promptTokens\":2"));
        assert!(call.contains("[REDACTED]"));
        drop(directory);
    }

    #[test]
    fn read_methods_return_records_and_skip_dangling_note_links() {
        let (_directory, ctx) = context();
        let note = ctx.project.notes.create(NoteItem::new("note")).unwrap();
        let mut task = TaskItem::new("task");
        task.id = "task-id".into();
        let task = ctx.project.tasks.create(task).unwrap();
        let mut task_with_dangling_note = task.clone();
        task_with_dangling_note.linked_note_ids = Some(vec![note.id.clone(), "missing".into()]);
        std::fs::write(
            ctx.project
                .root
                .join(".praide/tasks")
                .join(format!("{}.json", task.id)),
            serde_json::to_vec(&task_with_dangling_note).unwrap(),
        )
        .unwrap();
        assert_eq!(
            dispatch(&ctx, request(1, "tasks.get", json!({"id":task.id})))["result"]["title"],
            "task"
        );
        assert_eq!(
            dispatch(&ctx, request(2, "tasks.list", json!({})))["result"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            dispatch(
                &ctx,
                request(3, "notes.for_task", json!({"taskId":task.id}))
            )["result"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn tasks_get_and_list_return_anchors_never_anchor() {
        let (_directory, ctx) = context();
        let mut task = TaskItem::new("anchored");
        task.id = "anchored-id".into();
        task.anchors = Some(vec![crate::types::task::FileAnchor {
            kind: crate::types::task::FileAnchorKind::File,
            path: "src/main.rs".into(),
            label: None,
            line_number: None,
        }]);
        let task = ctx.project.tasks.create(task).unwrap();

        let got = dispatch(&ctx, request(1, "tasks.get", json!({"id": task.id})));
        let got_obj = got["result"].as_object().unwrap();
        assert!(got_obj.get("anchor").is_none());
        assert_eq!(got_obj["anchors"].as_array().unwrap().len(), 1);
        assert_eq!(got_obj["anchors"][0]["path"], "src/main.rs");

        let listed = dispatch(&ctx, request(2, "tasks.list", json!({})));
        let listed_arr = listed["result"].as_array().unwrap();
        assert_eq!(listed_arr.len(), 1);
        let first = listed_arr[0].as_object().unwrap();
        assert!(first.get("anchor").is_none());
        assert_eq!(first["anchors"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn run_context_reports_first_and_retry_attempts() {
        let (_directory, mut ctx) = context();
        let mut task = TaskItem::new("task");
        task.id = ctx.task_id.clone().unwrap();
        task.runs = Some(vec![ctx.run_id.clone()]);
        ctx.project.tasks.create(task.clone()).unwrap();
        let first_context = dispatch(&ctx, request(1, "run.context", json!({})))["result"].clone();
        assert_eq!(first_context["attempt"], 1);
        assert_eq!(first_context["patch"]["index"], 1);
        assert_eq!(first_context["patch"]["input"]["kind"], "task");
        assert_eq!(first_context["patch"]["resumed"], false);
        assert_eq!(first_context["patch"]["files"], json!([]));
        assert_eq!(first_context["patch"]["steps"], json!([]));
        assert!(first_context.get("previous").is_none());

        ctx.run_id = "retry-run".into();
        task.runs = Some(vec!["run-id".into(), ctx.run_id.clone()]);
        std::fs::write(
            ctx.project
                .root
                .join(".praide")
                .join("tasks")
                .join(format!("{}.json", task.id)),
            serde_json::to_vec(&task).unwrap(),
        )
        .unwrap();
        let mut retry_patch = files::create_running_patch_at(
            &ctx.project,
            &ctx.run_id,
            &task,
            1,
            files::PatchInput {
                kind: files::PatchInputKind::Task,
                text: String::new(),
                attachments: Vec::new(),
                task_rev: task.rev,
                task_hash: String::new(),
            },
            ctx.sink.as_ref(),
        )
        .unwrap();
        retry_patch.attempt = 2;
        let retry_path = ctx
            .project
            .root
            .join(".praide/runs")
            .join(&ctx.run_id)
            .join("patches/1.json");
        std::fs::write(retry_path, serde_json::to_vec(&retry_patch).unwrap()).unwrap();
        let retried_context =
            dispatch(&ctx, request(2, "run.context", json!({})))["result"].clone();
        assert_eq!(
            retried_context,
            json!({
                "runId":"retry-run",
                "taskId":"task-id",
                "workflow":"hello",
                "attempt":2,
                "patch":{
                    "index":1,
                    "input":{
                        "kind":"task",
                        "text":"",
                        "attachments":[],
                        "taskRev":task.rev,
                        "taskHash":""
                    },
                    "resumed":false,
                    "files":[],
                    "steps":[]
                },
                "patchCount":1,
                "resume":{"total":0,"done":0,"pending":[]}
            })
        );
    }

    #[test]
    fn step_rpc_updates_subtasks_persists_steps_and_enforces_step_rules() {
        let (_directory, ctx, sink) = context_with_sink();
        let mut task = TaskItem::new("task");
        task.id = ctx.task_id.clone().unwrap();
        let first = SubTask::new("first");
        let failed = SubTask::new("failed");
        let reviewed = SubTask::new("reviewed");
        let completed = SubTask::new("completed");
        task.sub_tasks = Some(vec![
            first.clone(),
            failed.clone(),
            reviewed.clone(),
            completed.clone(),
        ]);
        let mut task = ctx.project.tasks.create(task).unwrap();
        let first = task.sub_tasks.as_ref().unwrap()[0].clone();
        let failed = task.sub_tasks.as_ref().unwrap()[1].clone();
        let reviewed = task.sub_tasks.as_ref().unwrap()[2].clone();
        let completed = task.sub_tasks.as_ref().unwrap()[3].clone();
        for (subtask, status) in [
            (&failed, TaskStatus::Failed),
            (&reviewed, TaskStatus::NeedsReview),
            (&completed, TaskStatus::Completed),
        ] {
            task = ctx
                .project
                .tasks
                .set_subtask_status(&task.id, &subtask.id, status, Actor::Ui)
                .unwrap();
        }
        let mut other_task = TaskItem::new("other task");
        let foreign = SubTask::new("foreign");
        other_task.sub_tasks = Some(vec![foreign.clone()]);
        let foreign = ctx
            .project
            .tasks
            .create(other_task)
            .unwrap()
            .sub_tasks
            .unwrap()[0]
            .clone();
        sink.take();

        assert_eq!(
            dispatch(
                &ctx,
                request(1, "step.start", json!({"subtaskId":first.id}))
            )["result"],
            Value::Null
        );
        let events = sink.take();
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, ChangeEvent::TaskUpdated(_)))
                .count(),
            1
        );
        assert_eq!(
            ctx.project
                .tasks
                .get(ctx.task_id.as_deref().unwrap())
                .unwrap()
                .sub_tasks
                .unwrap()[0]
                .status,
            TaskStatus::Running
        );
        assert_eq!(ctx.record.lock().unwrap().steps.len(), 1);
        assert!(dispatch(
            &ctx,
            request(
                30,
                "patch.propose",
                json!({
                    "title":"step output",
                    "edits":[{"op":"write","path":"step.txt","content":"step"}]
                })
            )
        )["result"]["patchId"]
            .as_str()
            .is_some());

        for id in ["unknown", foreign.id.as_str()] {
            let response = dispatch(&ctx, request(2, "step.start", json!({"subtaskId":id})));
            assert_eq!(response["error"]["data"]["code"], "NotFound");
            assert!(response["error"]["data"]["message"]
                .as_str()
                .unwrap()
                .contains("subtaskId"));
        }
        assert_eq!(
            dispatch(
                &ctx,
                request(3, "step.start", json!({"subtaskId":failed.id}))
            )["error"]["data"]["code"],
            "Validation"
        );
        assert!(
            dispatch(
                &ctx,
                request(
                    4,
                    "step.finish",
                    json!({"subtaskId":first.id,"outcome":"completed"})
                )
            )["error"]["data"]["code"]
                == "Forbidden"
        );
        for (field, value) in [
            ("summary", "s".repeat(MAX_STEP_SUMMARY_CHARS + 1)),
            ("reason", "r".repeat(MAX_STEP_REASON_CHARS + 1)),
        ] {
            let mut params = json!({"subtaskId":first.id,"outcome":"failed"});
            params[field] = json!(value);
            let error = dispatch(&ctx, request(4, "step.finish", params))["error"].clone();
            assert_eq!(error["data"]["code"], "Validation");
            assert!(error["data"]["message"].as_str().unwrap().contains(field));
        }
        assert_eq!(
            dispatch(
                &ctx,
                request(
                    5,
                    "step.finish",
                    json!({"subtaskId":failed.id,"outcome":"failed"})
                )
            )["error"]["data"]["code"],
            "Validation"
        );

        sink.take();
        assert_eq!(
            dispatch(
                &ctx,
                request(
                    6,
                    "step.finish",
                    json!({"subtaskId":first.id,"outcome":"needs_review","summary":"ok"})
                )
            )["result"],
            Value::Null
        );
        let events = sink.take();
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, ChangeEvent::TaskUpdated(_)))
                .count(),
            1
        );
        let persisted: super::super::RunRecord =
            serde_json::from_slice(&std::fs::read(ctx.run_directory.join("run.json")).unwrap())
                .unwrap();
        assert_eq!(persisted.steps[0].outcome, Some(RunOutcome::NeedsReview));
        assert_eq!(persisted.steps[0].summary.as_deref(), Some("ok"));
        assert!(persisted.steps[0].ended_at.is_some());
        let patch_summary = files::patch_list(&ctx.project, &ctx.run_id)
            .unwrap()
            .remove(0);
        let patch = files::patch_get(&ctx.project, &ctx.run_id, &patch_summary.id).unwrap();
        assert_eq!(patch.steps[0].subtask_id, first.id);
        assert!(patch.steps[0].finished_at.is_some());
        assert_eq!(
            patch.steps[0]
                .result
                .as_ref()
                .and_then(|result| result.summary.as_deref()),
            Some("ok")
        );
        assert_eq!(patch.steps[0].files.len(), 1);
        assert_eq!(patch.steps[0].files[0].path, "step.txt");
        assert_eq!(
            ctx.project
                .tasks
                .get(ctx.task_id.as_deref().unwrap())
                .unwrap()
                .sub_tasks
                .unwrap()[0]
                .status,
            TaskStatus::NeedsReview
        );
        assert_eq!(
            dispatch(
                &ctx,
                request(
                    7,
                    "step.finish",
                    json!({"subtaskId":first.id,"outcome":"failed"})
                )
            )["error"]["data"]["code"],
            "Validation"
        );

        assert_eq!(
            dispatch(
                &ctx,
                request(8, "step.start", json!({"subtaskId":first.id}))
            )["result"],
            Value::Null
        );
        assert_eq!(
            dispatch(
                &ctx,
                request(
                    9,
                    "step.finish",
                    json!({"subtaskId":first.id,"outcome":"failed","reason":"retry failed"})
                )
            )["result"],
            Value::Null
        );
        assert_eq!(
            dispatch(
                &ctx,
                request(10, "step.start", json!({"subtaskId":failed.id}))
            )["result"],
            Value::Null
        );
        dispatch(
            &ctx,
            request(
                11,
                "step.finish",
                json!({"subtaskId":failed.id,"outcome":"needs_review"}),
            ),
        );
        assert_eq!(
            dispatch(
                &ctx,
                request(12, "step.start", json!({"subtaskId":reviewed.id}))
            )["result"],
            Value::Null
        );
        dispatch(
            &ctx,
            request(
                13,
                "step.finish",
                json!({"subtaskId":reviewed.id,"outcome":"failed"}),
            ),
        );
        assert_eq!(
            dispatch(
                &ctx,
                request(14, "step.start", json!({"subtaskId":completed.id}))
            )["error"]["data"]["code"],
            "InvalidTransition"
        );
        assert_eq!(ctx.record.lock().unwrap().steps.len(), 4);

        let task = ctx
            .project
            .tasks
            .get(ctx.task_id.as_deref().unwrap())
            .unwrap();
        let mut steps_full = ctx.record.lock().unwrap();
        steps_full.steps = (0..200)
            .map(|index| super::super::RunStep {
                subtask_id: format!("closed-{index}"),
                started_at: 1,
                ended_at: Some(2),
                outcome: Some(RunOutcome::NeedsReview),
                summary: None,
                reason: None,
            })
            .collect();
        drop(steps_full);
        let error = dispatch(
            &ctx,
            request(
                15,
                "step.start",
                json!({"subtaskId":task.sub_tasks.unwrap()[0].id}),
            ),
        )["error"]
            .clone();
        assert_eq!(error["data"]["code"], "Validation");
        assert!(error["data"]["message"].as_str().unwrap().contains("steps"));
    }

    #[test]
    fn conversation_rpc_patches_summary_and_thinking() {
        let (_directory, ctx, sink) = context_with_sink();
        let mut task = TaskItem::new("conversation task");
        task.id = ctx.task_id.clone().unwrap();
        let task = ctx.project.tasks.create(task).unwrap();
        files::finish_running_patch(
            &ctx.project,
            &ctx.run_id,
            RunOutcome::NeedsReview,
            None,
            Some("first response".into()),
            ctx.sink.as_ref(),
        )
        .unwrap();
        files::create_running_patch_at(
            &ctx.project,
            &ctx.run_id,
            &task,
            2,
            files::PatchInput {
                kind: files::PatchInputKind::Feedback,
                text: "feedback secret".into(),
                attachments: vec![files::PatchAttachment {
                    path: "src/hello.txt".into(),
                }],
                task_rev: task.rev,
                task_hash: "hash".into(),
            },
            ctx.sink.as_ref(),
        )
        .unwrap();

        let paged = dispatch(
            &ctx,
            request(1, "run.patches", json!({"after":0,"limit":1})),
        );
        assert_eq!(paged["error"]["code"], Value::Null);
        assert_eq!(paged["result"]["patches"][0]["index"], 1);
        assert_eq!(paged["result"]["more"], false);
        assert!(paged["result"]["patches"][0].get("thinking").is_none());

        let summary = dispatch(
            &ctx,
            request(
                2,
                "run.set_summary",
                json!({"text":"summary secret","upToPatch":1}),
            ),
        );
        assert_eq!(summary["error"]["code"], Value::Null);
        let context = dispatch(&ctx, request(3, "run.context", json!({})))["result"].clone();
        assert_eq!(context["summary"]["text"], "summary secret");
        assert_eq!(context["summary"]["upToPatch"], 1);
        assert_eq!(context["patch"]["input"]["kind"], "feedback");
        assert_eq!(context["patch"]["input"]["text"], "feedback secret");

        files::start_patch_step(
            &ctx.project,
            &ctx.run_id,
            "subtask-1",
            now_ms(),
            ctx.sink.as_ref(),
        )
        .unwrap();
        sink.take();
        let before = files::patch_records(&ctx.project, &ctx.run_id)
            .unwrap()
            .into_iter()
            .find(|(index, _)| *index == 2)
            .unwrap()
            .1
            .rev;
        let thinking = dispatch(
            &ctx,
            request(4, "patch.thinking", json!({"text":"thinking secret"})),
        );
        assert_eq!(thinking["error"]["code"], Value::Null);
        let after = files::patch_records(&ctx.project, &ctx.run_id)
            .unwrap()
            .into_iter()
            .find(|(index, _)| *index == 2)
            .unwrap()
            .1
            .rev;
        assert_eq!(before, after);

        let thinking_path = ctx
            .project
            .root
            .join(".praide/runs")
            .join(&ctx.run_id)
            .join("patches/2.thinking.jsonl");
        let thinking_file = std::fs::read_to_string(&thinking_path).unwrap();
        assert!(thinking_file.contains("subtask-1"));
        assert!(!thinking_file.contains("PATCH_TEXT_THAT_MUST_NOT_EXIST"));
        assert!(sink.take().is_empty());

        files::finish_patch_step(
            &ctx.project,
            &ctx.run_id,
            "subtask-1",
            RunOutcome::NeedsReview,
            None,
            None,
            now_ms(),
            ctx.sink.as_ref(),
        )
        .unwrap();
        let no_open_step = dispatch(
            &ctx,
            request(6, "patch.thinking", json!({"text":"outside step"})),
        );
        assert_eq!(no_open_step["error"]["code"], Value::Null);
        let lines = std::fs::read_to_string(thinking_path)
            .unwrap()
            .lines()
            .map(serde_json::from_str::<Value>)
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(lines[0]["subtaskId"], "subtask-1");
        assert!(lines[1]["subtaskId"].is_null());

        let unknown = dispatch(
            &ctx,
            request(7, "patch.thinking", json!({"text":"x","extra":true})),
        );
        assert_eq!(unknown["error"]["code"], -32602);
    }

    #[test]
    fn run_context_marks_only_journaled_retries_as_resumed() {
        let (_directory, ctx) = context();
        let mut task = TaskItem::new("retry task");
        task.id = ctx.task_id.clone().unwrap();
        ctx.project.tasks.create(task).unwrap();
        let (_, patch) = files::patch_records(&ctx.project, &ctx.run_id)
            .unwrap()
            .remove(0);
        let patch_path = ctx.run_directory.join("patches/1.json");
        let mut patch_value: Value =
            serde_json::from_slice(&std::fs::read(&patch_path).unwrap()).unwrap();
        let patch_input = patch_value["input"].clone();
        patch_value["attempt"] = json!(2);
        patch_value["files"] = json!([{
            "path":"src/finished.py",
            "op":"modify",
            "after":"PATCH_FILE_TEXT_MUST_NOT_APPEAR"
        }]);
        patch_value["steps"] = json!([{
            "subtaskId":"finished-step",
            "startedAt":10,
            "finishedAt":20,
            "result":{"outcome":"needs_review","summary":"finished summary"},
            "files":[{"path":"src/finished.py","op":"modify"}]
        }]);
        std::fs::write(&patch_path, serde_json::to_vec(&patch_value).unwrap()).unwrap();
        let journal = ctx
            .run_directory
            .join("patches")
            .join(format!("{}.journal.json", patch.id));
        std::fs::write(&journal, "{}").unwrap();

        let with_journal = dispatch(&ctx, request(1, "run.context", json!({})))["result"].clone();
        assert_eq!(
            with_journal,
            json!({
                "runId":"run-id",
                "taskId":"task-id",
                "workflow":"hello",
                "attempt":2,
                "patch":{
                    "index":1,
                    "input":patch_input,
                    "resumed":true,
                    "files":[{"path":"src/finished.py","op":"modify"}],
                    "steps":[{
                        "subtaskId":"finished-step",
                        "result":{"outcome":"needs_review","summary":"finished summary"},
                        "files":[{"path":"src/finished.py","op":"modify"}]
                    }]
                },
                "patchCount":1,
                "resume":{"total":0,"done":0,"pending":[]}
            })
        );
        assert!(!with_journal
            .to_string()
            .contains("PATCH_FILE_TEXT_MUST_NOT_APPEAR"));
        assert!(!with_journal.to_string().contains("thinking"));

        std::fs::remove_file(journal).unwrap();
        let without_journal =
            dispatch(&ctx, request(2, "run.context", json!({})))["result"].clone();
        assert_eq!(without_journal["attempt"], 2);
        assert_eq!(without_journal["patch"]["resumed"], false);
        assert_eq!(
            without_journal["patch"]["files"][0]["path"],
            "src/finished.py"
        );
        assert_eq!(
            without_journal["patch"]["steps"][0]["subtaskId"],
            "finished-step"
        );
        assert!(without_journal.get("previous").is_none());
    }

    #[test]
    fn run_context_reports_recovered_failed_step_on_journaled_resume() {
        let (_directory, ctx) = context();
        let mut task = TaskItem::new("recovered task");
        task.id = ctx.task_id.clone().unwrap();
        task.status = crate::types::task::TaskStatus::Running;
        let mut subtask = SubTask::new("Interrupted step");
        subtask.status = crate::types::task::TaskStatus::Running;
        task.sub_tasks = Some(vec![subtask]);
        let task = ctx.project.tasks.create(task).unwrap();
        let subtask_id = task.sub_tasks.as_ref().unwrap()[0].id.clone();

        files::start_patch_step(
            &ctx.project,
            &ctx.run_id,
            &subtask_id,
            10,
            ctx.sink.as_ref(),
        )
        .unwrap();
        let (_, patch) = files::patch_records(&ctx.project, &ctx.run_id)
            .unwrap()
            .remove(0);
        let journal = ctx
            .run_directory
            .join("patches")
            .join(format!("{}.journal.json", patch.id));
        std::fs::write(&journal, "{}").unwrap();

        let mut run_record = ctx.record.lock().unwrap().clone();
        run_record.steps.push(super::super::RunStep {
            subtask_id: subtask_id.clone(),
            started_at: 10,
            ended_at: None,
            outcome: None,
            summary: None,
            reason: None,
        });
        *ctx.record.lock().unwrap() = run_record.clone();
        super::super::write_run_record(&ctx.run_directory, &run_record).unwrap();
        super::super::recover_interrupted_runs(
            &ctx.project.root,
            &ctx.project.tasks,
            ctx.sink.as_ref(),
        );

        let recovered = files::patch_get(&ctx.project, &ctx.run_id, &patch.id).unwrap();
        assert_eq!(recovered.status, files::PatchStatus::Failed);
        assert_eq!(
            recovered.steps[0]
                .result
                .as_ref()
                .and_then(|result| result.reason.as_deref()),
            Some("interrupted")
        );
        files::reopen_failed_patch(
            &ctx.project,
            &ctx.run_id,
            &patch.id,
            recovered.input.clone().unwrap(),
            true,
            ctx.sink.as_ref(),
        )
        .unwrap();

        let input = serde_json::to_value(recovered.input.unwrap()).unwrap();
        let resumed = dispatch(&ctx, request(1, "run.context", json!({})))["result"].clone();
        assert_eq!(
            resumed,
            json!({
                "runId":"run-id",
                "taskId":"task-id",
                "workflow":"hello",
                "attempt":2,
                "patch":{
                    "index":1,
                    "input":input,
                    "resumed":true,
                    "files":[],
                    "steps":[{
                        "subtaskId":subtask_id,
                        "result":{"outcome":"failed","reason":"interrupted"},
                        "files":[]
                    }]
                },
                "patchCount":1,
                "resume":{
                    "total":1,
                    "done":0,
                    "pending":[{
                        "id":subtask_id,
                        "title":"Interrupted step",
                        "status":"failed"
                    }]
                }
            })
        );
    }

    #[test]
    fn conversation_context_and_pagination_return_exact_redacted_shapes() {
        let (_directory, ctx) = context();
        let mut task = TaskItem::new("conversation task");
        task.id = ctx.task_id.clone().unwrap();
        let task = ctx.project.tasks.create(task).unwrap();

        let first_path = ctx.run_directory.join("patches/1.json");
        let mut first: files::Patch =
            serde_json::from_slice(&std::fs::read(&first_path).unwrap()).unwrap();
        first.input = Some(files::PatchInput {
            kind: files::PatchInputKind::Task,
            text: String::new(),
            attachments: Vec::new(),
            task_rev: task.rev,
            task_hash: "task-hash-1".into(),
        });
        std::fs::write(&first_path, serde_json::to_vec(&first).unwrap()).unwrap();

        let first_context = dispatch(&ctx, request(1, "run.context", json!({})))["result"].clone();
        assert_eq!(
            first_context,
            json!({
                "runId":"run-id",
                "taskId":"task-id",
                "workflow":"hello",
                "attempt":1,
                "patch":{
                    "index":1,
                    "input":{
                        "kind":"task",
                        "text":"",
                        "attachments":[],
                        "taskRev":task.rev,
                        "taskHash":"task-hash-1"
                    },
                    "resumed":false,
                    "files":[],
                    "steps":[]
                },
                "patchCount":1,
                "resume":{"total":0,"done":0,"pending":[]}
            })
        );
        assert!(first_context.get("previous").is_none());

        first.status = files::PatchStatus::Applied;
        first.created_at = 101;
        first.finished_at = Some(102);
        first.result = Some(files::PatchResult {
            outcome: files::PatchResultOutcome::NeedsReview,
            summary: Some("first summary".into()),
            reason: None,
        });
        std::fs::write(&first_path, serde_json::to_vec(&first).unwrap()).unwrap();

        let second = files::create_running_patch_at(
            &ctx.project,
            &ctx.run_id,
            &task,
            2,
            files::PatchInput {
                kind: files::PatchInputKind::Feedback,
                text: "earlier feedback".into(),
                attachments: vec![files::PatchAttachment {
                    path: "src/earlier.txt".into(),
                }],
                task_rev: task.rev,
                task_hash: "task-hash-2".into(),
            },
            ctx.sink.as_ref(),
        )
        .unwrap();
        let second_path = ctx.run_directory.join("patches/2.json");
        let mut second = second;
        second.status = files::PatchStatus::Pending;
        second.created_at = 201;
        second.finished_at = Some(202);
        second.result = Some(files::PatchResult {
            outcome: files::PatchResultOutcome::NeedsReview,
            summary: Some("second summary".into()),
            reason: None,
        });
        second.files.push(files::PatchFile {
            path: "src/patch.txt".into(),
            op: files::PatchOp::Modify,
            base_sha256: None,
            before: None,
            after: "PATCH_FILE_TEXT_MUST_NOT_APPEAR".into(),
        });
        second.steps.push(files::PatchStep {
            subtask_id: "step-2".into(),
            started_at: 203,
            finished_at: Some(204),
            result: Some(files::PatchStepResult {
                outcome: RunOutcome::NeedsReview,
                summary: Some("step summary".into()),
                reason: None,
            }),
            files: vec![files::PatchStepFile {
                path: "src/step.txt".into(),
                op: files::PatchOp::Create,
            }],
        });
        std::fs::write(&second_path, serde_json::to_vec(&second).unwrap()).unwrap();

        files::create_running_patch_at(
            &ctx.project,
            &ctx.run_id,
            &task,
            3,
            files::PatchInput {
                kind: files::PatchInputKind::Feedback,
                text: "current feedback".into(),
                attachments: vec![files::PatchAttachment {
                    path: "src/current.txt".into(),
                }],
                task_rev: task.rev,
                task_hash: "task-hash-3".into(),
            },
            ctx.sink.as_ref(),
        )
        .unwrap();

        let current_context =
            dispatch(&ctx, request(2, "run.context", json!({})))["result"].clone();
        assert_eq!(
            current_context,
            json!({
                "runId":"run-id",
                "taskId":"task-id",
                "workflow":"hello",
                "attempt":1,
                "patch":{
                    "index":3,
                    "input":{
                        "kind":"feedback",
                        "text":"current feedback",
                        "attachments":[{"path":"src/current.txt"}],
                        "taskRev":task.rev,
                        "taskHash":"task-hash-3"
                    },
                    "resumed":false,
                    "files":[],
                    "steps":[]
                },
                "patchCount":3,
                "resume":{"total":0,"done":0,"pending":[]}
            })
        );
        assert!(current_context.get("previous").is_none());

        let paged = dispatch(
            &ctx,
            request(3, "run.patches", json!({"after":0,"limit":2})),
        )["result"]
            .clone();
        assert_eq!(
            paged,
            json!({
                "patches":[
                    {
                        "index":1,
                        "status":"applied",
                        "attempt":1,
                        "input":{
                            "kind":"task",
                            "text":"",
                            "attachments":[],
                            "taskRev":task.rev,
                            "taskHash":"task-hash-1"
                        },
                        "result":{"outcome":"needs_review","summary":"first summary"},
                        "files":[],
                        "steps":[],
                        "createdAt":101,
                        "finishedAt":102
                    },
                    {
                        "index":2,
                        "status":"pending",
                        "attempt":1,
                        "input":{
                            "kind":"feedback",
                            "text":"earlier feedback",
                            "attachments":[{"path":"src/earlier.txt"}],
                            "taskRev":task.rev,
                            "taskHash":"task-hash-2"
                        },
                        "result":{"outcome":"needs_review","summary":"second summary"},
                        "files":[{"path":"src/patch.txt","op":"modify"}],
                        "steps":[{
                            "subtaskId":"step-2",
                            "result":{"outcome":"needs_review","summary":"step summary"},
                            "files":[{"path":"src/step.txt","op":"create"}]
                        }],
                        "createdAt":201,
                        "finishedAt":202
                    }
                ],
                "more":false
            })
        );
        assert!(!paged
            .to_string()
            .contains("PATCH_FILE_TEXT_MUST_NOT_APPEAR"));

        let first_page = dispatch(
            &ctx,
            request(4, "run.patches", json!({"after":0,"limit":1})),
        )["result"]
            .clone();
        assert_eq!(first_page["patches"].as_array().unwrap().len(), 1);
        assert_eq!(first_page["patches"][0]["index"], 1);
        assert_eq!(first_page["more"], true);
        let later_page = dispatch(
            &ctx,
            request(5, "run.patches", json!({"after":1,"limit":1})),
        )["result"]
            .clone();
        assert_eq!(later_page["patches"][0]["index"], 2);
        assert_eq!(later_page["more"], false);

        let unknown = dispatch(
            &ctx,
            request(6, "run.patches", json!({"after":0,"limit":2,"extra":true})),
        );
        assert_eq!(unknown["error"]["code"], -32602);
    }

    #[test]
    fn conversation_summary_validates_and_survives_a_later_rpc_process() {
        let (_directory, ctx) = context();
        let mut task = TaskItem::new("summary task");
        task.id = ctx.task_id.clone().unwrap();
        let task = ctx.project.tasks.create(task).unwrap();
        files::finish_running_patch(
            &ctx.project,
            &ctx.run_id,
            RunOutcome::NeedsReview,
            None,
            None,
            ctx.sink.as_ref(),
        )
        .unwrap();
        files::create_running_patch_at(
            &ctx.project,
            &ctx.run_id,
            &task,
            2,
            files::PatchInput {
                kind: files::PatchInputKind::Task,
                text: String::new(),
                attachments: Vec::new(),
                task_rev: task.rev,
                task_hash: "current".into(),
            },
            ctx.sink.as_ref(),
        )
        .unwrap();

        for (text, up_to_patch) in [
            (
                "x".repeat(super::super::MAX_CONVERSATION_SUMMARY_BYTES + 1),
                1,
            ),
            ("at current".to_string(), 2),
            ("missing patch".to_string(), 99),
        ] {
            let error = dispatch(
                &ctx,
                request(
                    1,
                    "run.set_summary",
                    json!({"text":text,"upToPatch":up_to_patch}),
                ),
            )["error"]
                .clone();
            assert_eq!(error["data"]["code"], "Validation");
        }
        let unknown = dispatch(
            &ctx,
            request(
                2,
                "run.set_summary",
                json!({"text":"valid","upToPatch":1,"extra":true}),
            ),
        );
        assert_eq!(unknown["error"]["code"], -32602);

        for text in ["first summary", "last summary"] {
            let response = dispatch(
                &ctx,
                request(3, "run.set_summary", json!({"text":text,"upToPatch":1})),
            );
            assert_eq!(response["error"]["code"], Value::Null);
        }

        let persisted: super::super::RunRecord =
            serde_json::from_slice(&std::fs::read(ctx.run_directory.join("run.json")).unwrap())
                .unwrap();
        let expected_updated_at = persisted.conversation_summary.as_ref().unwrap().updated_at;
        let later_process = RpcContext {
            record: Arc::new(Mutex::new(persisted)),
            ..ctx
        };
        let later_context =
            dispatch(&later_process, request(4, "run.context", json!({})))["result"].clone();
        assert_eq!(
            later_context["summary"],
            json!({
                "text":"last summary",
                "upToPatch":1,
                "updatedAt":expected_updated_at
            })
        );
    }

    #[test]
    fn rpc_trace_and_run_log_exclude_feedback_summary_and_thinking_text() {
        let (_directory, ctx) = context();
        let mut task = TaskItem::new("private conversation task");
        task.id = ctx.task_id.clone().unwrap();
        let task = ctx.project.tasks.create(task).unwrap();
        let first_path = ctx.run_directory.join("patches/1.json");
        let mut first: files::Patch =
            serde_json::from_slice(&std::fs::read(&first_path).unwrap()).unwrap();
        first.status = files::PatchStatus::Applied;
        first.input = Some(files::PatchInput {
            kind: files::PatchInputKind::Feedback,
            text: "FEEDBACK_SECRET".into(),
            attachments: vec![files::PatchAttachment {
                path: "src/feedback.txt".into(),
            }],
            task_rev: task.rev,
            task_hash: "feedback-hash".into(),
        });
        std::fs::write(&first_path, serde_json::to_vec(&first).unwrap()).unwrap();
        files::create_running_patch_at(
            &ctx.project,
            &ctx.run_id,
            &task,
            2,
            files::PatchInput {
                kind: files::PatchInputKind::Task,
                text: String::new(),
                attachments: Vec::new(),
                task_rev: task.rev,
                task_hash: "current-hash".into(),
            },
            ctx.sink.as_ref(),
        )
        .unwrap();
        std::fs::write(
            ctx.run_directory.join("run.log"),
            "spawn patch 2 attempt 1\n",
        )
        .unwrap();

        for (id, method, params) in [
            (1, "run.context", json!({})),
            (
                2,
                "run.set_summary",
                json!({"text":"SUMMARY_SECRET","upToPatch":1}),
            ),
            (3, "patch.thinking", json!({"text":"THINKING_SECRET"})),
            (4, "run.patches", json!({"after":0,"limit":1})),
        ] {
            let line = json!({
                "jsonrpc":"2.0",
                "id":id,
                "method":method,
                "params":params
            })
            .to_string();
            let response = handle_line(&ctx, &line);
            assert!(response.get("error").is_none(), "{response}");
        }

        let run_log = std::fs::read_to_string(ctx.run_directory.join("run.log")).unwrap();
        let trace = std::fs::read_to_string(ctx.trace_path).unwrap();
        for secret in ["FEEDBACK_SECRET", "SUMMARY_SECRET", "THINKING_SECRET"] {
            assert!(!run_log.contains(secret));
            assert!(!trace.contains(secret));
        }
    }

    #[test]
    fn run_context_reports_resume_without_previous_field() {
        let (_directory, ctx) = context();
        let mut task = TaskItem::new("task");
        task.id = ctx.task_id.clone().unwrap();
        let statuses = [
            TaskStatus::NeedsReview,
            TaskStatus::Failed,
            TaskStatus::Ready,
            TaskStatus::Completed,
        ]
        .into_iter()
        .map(|_| SubTask::new("step"))
        .collect::<Vec<_>>();
        task.sub_tasks = Some(statuses.clone());
        task.runs = Some(vec!["previous-run".into(), ctx.run_id.clone()]);
        let mut task = ctx.project.tasks.create(task).unwrap();
        let statuses_for_subtasks = task
            .sub_tasks
            .as_ref()
            .unwrap()
            .iter()
            .map(|subtask| subtask.id.clone())
            .zip([
                TaskStatus::NeedsReview,
                TaskStatus::Failed,
                TaskStatus::Ready,
                TaskStatus::Completed,
            ])
            .collect::<Vec<_>>();
        for (subtask_id, status) in statuses_for_subtasks {
            if status != TaskStatus::Ready {
                task = ctx
                    .project
                    .tasks
                    .set_subtask_status(&task.id, &subtask_id, status, Actor::Ui)
                    .unwrap();
            }
        }
        let statuses = task.sub_tasks.clone().unwrap();

        let result = dispatch(&ctx, request(1, "run.context", json!({})))["result"].clone();
        assert_eq!(result["resume"]["total"], 4);
        assert_eq!(result["resume"]["done"], 2);
        assert_eq!(
            result["resume"]["pending"],
            json!([
                {"id":statuses[1].id,"title":"step","status":"failed"},
                {"id":statuses[2].id,"title":"step","status":"ready"}
            ])
        );
        assert!(result.get("previous").is_none());

        let mut empty = TaskItem::new("empty");
        empty.id = ctx.task_id.clone().unwrap();
        empty.runs = None;
        ctx.project
            .tasks
            .delete(ctx.task_id.as_deref().unwrap())
            .unwrap();
        let empty = ctx.project.tasks.create(empty).unwrap();
        files::create_running_patch_at(
            &ctx.project,
            &ctx.run_id,
            &empty,
            1,
            files::PatchInput {
                kind: files::PatchInputKind::Task,
                text: String::new(),
                attachments: Vec::new(),
                task_rev: empty.rev,
                task_hash: String::new(),
            },
            ctx.sink.as_ref(),
        )
        .unwrap();
        let result = dispatch(&ctx, request(2, "run.context", json!({})))["result"].clone();
        assert_eq!(result["resume"], json!({"total":0,"done":0,"pending":[]}));
        assert!(result.get("previous").is_none());
    }

    #[test]
    fn workflow_can_propose_and_list_without_creating_a_task() {
        let (_directory, ctx) = context();
        let proposal = dispatch(
            &ctx,
            request(1, "tasks.propose", json!({"title":"follow up"})),
        );
        assert_eq!(proposal["error"]["code"], Value::Null);
        let proposal_id = proposal["result"]["proposalId"].as_str().unwrap();
        assert!(ctx.project.tasks.get(proposal_id).is_err());
        let listed = dispatch(&ctx, request(2, "proposals.list", json!({})));
        assert_eq!(
            listed["result"],
            json!([{"id":proposal_id,"title":"follow up","status":"pending"}])
        );
    }

    #[test]
    fn workflow_can_propose_each_kind_with_a_presentation_hint() {
        let (_directory, ctx) = context();
        let mut current = TaskItem::new("current");
        current.id = ctx.task_id.clone().unwrap();
        let current = ctx.project.tasks.create(current).unwrap();

        let task = dispatch(
            &ctx,
            request(
                1,
                "tasks.propose",
                json!({"title":"single","presentation":"display"}),
            ),
        );
        assert_eq!(task["error"]["code"], Value::Null);

        let batch = dispatch(
            &ctx,
            request(
                2,
                "tasks.propose_batch",
                json!({
                    "sourceTaskId":current.id,
                    "presentation":"notify",
                    "items":[
                        {"key":"first","title":"First step"},
                        {"key":"second","title":"Second step","dependsOnKey":"first"}
                    ]
                }),
            ),
        );
        assert_eq!(batch["error"]["code"], Value::Null);

        let subtasks = dispatch(
            &ctx,
            request(
                3,
                "tasks.propose_subtasks",
                json!({
                    "taskId":current.id,
                    "items":[{"title":"child"}],
                    "presentation":"display"
                }),
            ),
        );
        assert_eq!(subtasks["error"]["code"], Value::Null);

        let records = ctx.project.proposals.list().unwrap().records;
        assert_eq!(records.len(), 3);
        assert!(records
            .iter()
            .any(|proposal| proposal.presentation == Presentation::Display));
        assert!(records
            .iter()
            .any(|proposal| proposal.kind == ProposalKind::Tasks));
        assert!(records
            .iter()
            .any(|proposal| proposal.kind == ProposalKind::Subtasks));
        assert!(records
            .iter()
            .all(|proposal| proposal.status == ProposalStatus::Pending));
        assert_eq!(ctx.project.tasks.list().unwrap().records.len(), 1);
    }

    #[test]
    #[ignore = "requires uv and Python"]
    fn propose_split_script_persists_proposal_without_creating_tasks() {
        let directory = tempdir().unwrap();
        let state = ProjectState::default();
        state.open(directory.path(), NoopSink).unwrap();
        let project = state.services().unwrap();
        let task = project
            .tasks
            .create(TaskItem::new("original task"))
            .unwrap();
        let sdk_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("sdk")
            .join("python");
        let script = sdk_dir.join("examples").join("propose_split.py");
        let mut child = Command::new("uv")
            .arg("run")
            .arg("--script")
            .arg(&script)
            .current_dir(&project.root)
            .env("PYTHONPATH", &sdk_dir)
            .env("PRAIDE_RUN_ID", "integration-run")
            .env("PRAIDE_API_VERSION", "1")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("uv must be installed to run the ignored integration test");
        let mut reader = BufReader::new(child.stdout.take().unwrap());
        let mut input = child.stdin.take().unwrap();
        let context = RpcContext {
            run_id: "integration-run".into(),
            task_id: Some(task.id.clone()),
            workflow: "propose".into(),
            project: project.clone(),
            finish: Arc::new(Mutex::new(None)),
            record: Arc::new(Mutex::new(super::super::RunRecord {
                run_id: "integration-run".into(),
                task_id: Some(task.id.clone()),
                workflow: "propose".into(),
                source: super::super::workflows::WorkflowSource::Project,
                script_hash: "hash".into(),
                started_at: 1,
                ended_at: None,
                outcome: None,
                reason: None,
                summary: None,
                steps: Vec::new(),
                task_snapshot: Default::default(),
                conversation_summary: None,
            })),
            run_directory: project.root.join(".praide/runs/integration-run"),
            sink: Arc::new(NoopSink),
            version_mismatch: Arc::new(AtomicBool::new(false)),
            trace_path: project
                .root
                .join(".praide/runs/integration-run/trace.jsonl"),
            trace_bytes: AtomicU64::new(0),
            models: Arc::new(ModelBroker::with_default_client(
                Arc::new(Registry::default()),
                Arc::new(ModelCallControl::default()),
                project.root.join(".praide/runs/integration-run"),
            )),
        };
        let mut line = String::new();
        loop {
            line.clear();
            if reader.read_line(&mut line).unwrap() == 0 {
                break;
            }
            let response = handle_line(&context, line.trim_end());
            serde_json::to_writer(&mut input, &response).unwrap();
            input.write_all(b"\n").unwrap();
            input.flush().unwrap();
        }
        drop(input);
        let status = child.wait().unwrap();
        let mut stderr = String::new();
        child
            .stderr
            .take()
            .unwrap()
            .read_to_string(&mut stderr)
            .unwrap();
        assert!(status.success(), "workflow failed: {stderr}");

        let proposals = project.proposals.list().unwrap().records;
        assert_eq!(proposals.len(), 1);
        assert_eq!(proposals[0].status, ProposalStatus::Pending);
        assert_eq!(proposals[0].kind, ProposalKind::Tasks);
        assert_eq!(proposals[0].payload.title(), "First step");
        assert!(project
            .root
            .join(".praide/runs/proposals")
            .join(format!("{}.json", proposals[0].id))
            .is_file());
        let tasks = project.tasks.list().unwrap().records;
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].id, task.id);
    }

    #[test]
    #[ignore = "requires uv and Python"]
    fn steps_script_fails_second_subtask_and_retry_resume_lists_remaining_steps() {
        let directory = tempdir().unwrap();
        let state = ProjectState::default();
        let sink = RecordingSink::default();
        state.open(directory.path(), sink.clone()).unwrap();
        let project = state.services().unwrap();
        let mut task = TaskItem::new("step integration");
        let mut first = SubTask::new("first");
        first.description = Some("succeeds".into());
        let second = SubTask::new("FAIL: second");
        let third = SubTask::new("third");
        task.sub_tasks = Some(vec![first, second, third]);
        let task = project.tasks.create(task).unwrap();
        let step_ids = task
            .sub_tasks
            .as_ref()
            .unwrap()
            .iter()
            .map(|item| item.id.clone())
            .collect::<Vec<_>>();
        let run_id = "integration-run";
        let task = project
            .tasks
            .start_with_run(&task.id, task.rev, run_id.into(), Actor::Ui)
            .unwrap();
        let run_directory = project.root.join(".praide/runs").join(run_id);
        let record = super::super::RunRecord {
            run_id: run_id.into(),
            task_id: Some(task.id.clone()),
            workflow: "steps".into(),
            source: super::super::workflows::WorkflowSource::Project,
            script_hash: "test-hash".into(),
            started_at: 1,
            ended_at: None,
            outcome: None,
            reason: None,
            summary: None,
            steps: Vec::new(),
            task_snapshot: Default::default(),
            conversation_summary: None,
        };
        super::super::write_run_record(&run_directory, &record).unwrap();
        let sdk_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("sdk")
            .join("python");
        let script = sdk_dir.join("examples").join("steps.py");
        let mut child = Command::new("uv")
            .arg("run")
            .arg("--script")
            .arg(&script)
            .current_dir(&project.root)
            .env("PYTHONPATH", &sdk_dir)
            .env("PRAIDE_RUN_ID", run_id)
            .env("PRAIDE_API_VERSION", "1")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("uv must be installed to run the ignored integration test");
        let mut reader = BufReader::new(child.stdout.take().unwrap());
        let mut input = child.stdin.take().unwrap();
        let context = RpcContext {
            run_id: run_id.into(),
            task_id: Some(task.id.clone()),
            workflow: "steps".into(),
            project: project.clone(),
            finish: Arc::new(Mutex::new(None)),
            record: Arc::new(Mutex::new(record)),
            run_directory: run_directory.clone(),
            sink: Arc::new(sink),
            version_mismatch: Arc::new(AtomicBool::new(false)),
            trace_path: run_directory.join("trace.jsonl"),
            trace_bytes: AtomicU64::new(0),
            models: Arc::new(ModelBroker::with_default_client(
                Arc::new(Registry::default()),
                Arc::new(ModelCallControl::default()),
                run_directory.clone(),
            )),
        };
        let mut line = String::new();
        loop {
            line.clear();
            if reader.read_line(&mut line).unwrap() == 0 {
                break;
            }
            let response = handle_line(&context, line.trim_end());
            serde_json::to_writer(&mut input, &response).unwrap();
            input.write_all(b"\n").unwrap();
            input.flush().unwrap();
        }
        drop(input);
        let status = child.wait().unwrap();
        let mut stderr = String::new();
        child
            .stderr
            .take()
            .unwrap()
            .read_to_string(&mut stderr)
            .unwrap();
        assert!(status.success(), "workflow failed: {stderr}");
        assert_eq!(
            context.finish.lock().unwrap().as_ref().unwrap().outcome,
            RunOutcome::Failed
        );
        let first_run_task = project.tasks.get(&task.id).unwrap();
        assert_eq!(
            first_run_task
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
        {
            let mut record = context.record.lock().unwrap();
            record.ended_at = Some(now_ms());
            record.outcome = Some(RunOutcome::Failed);
            record.reason = Some("Step failed: second".into());
            super::super::write_run_record(&run_directory, &record).unwrap();
        }
        let failed_task = project
            .tasks
            .set_status(
                &task.id,
                TaskStatus::Failed,
                first_run_task.rev,
                Actor::System,
            )
            .unwrap();
        let ready_task = project
            .tasks
            .set_status(&task.id, TaskStatus::Ready, failed_task.rev, Actor::Ui)
            .unwrap();
        let retry_id = "integration-retry";
        let retry_task = project
            .tasks
            .start_with_run(&task.id, ready_task.rev, retry_id.into(), Actor::Ui)
            .unwrap();
        let retry_dir = project.root.join(".praide/runs").join(retry_id);
        let retry_record = super::super::RunRecord {
            run_id: retry_id.into(),
            task_id: Some(task.id.clone()),
            workflow: "steps".into(),
            source: super::super::workflows::WorkflowSource::Project,
            script_hash: "test-hash".into(),
            started_at: 3,
            ended_at: None,
            outcome: None,
            reason: None,
            summary: None,
            steps: Vec::new(),
            task_snapshot: Default::default(),
            conversation_summary: None,
        };
        super::super::write_run_record(&retry_dir, &retry_record).unwrap();
        files::create_running_patch_at(
            &project,
            retry_id,
            &retry_task,
            1,
            files::PatchInput {
                kind: files::PatchInputKind::Task,
                text: String::new(),
                attachments: Vec::new(),
                task_rev: retry_task.rev,
                task_hash: String::new(),
            },
            &NoopSink,
        )
        .unwrap();
        let retry_context = RpcContext {
            run_id: retry_id.into(),
            task_id: Some(task.id),
            workflow: "steps".into(),
            project: project.clone(),
            finish: Arc::new(Mutex::new(None)),
            record: Arc::new(Mutex::new(retry_record)),
            run_directory: retry_dir.clone(),
            sink: Arc::new(NoopSink),
            version_mismatch: Arc::new(AtomicBool::new(false)),
            trace_path: project
                .root
                .join(".praide/runs/integration-retry/trace.jsonl"),
            trace_bytes: AtomicU64::new(0),
            models: Arc::new(ModelBroker::with_default_client(
                Arc::new(Registry::default()),
                Arc::new(ModelCallControl::default()),
                retry_dir.clone(),
            )),
        };
        let result =
            dispatch(&retry_context, request(20, "run.context", json!({})))["result"].clone();
        assert_eq!(
            result["resume"]["pending"],
            json!([
                {"id":step_ids[1],"title":"FAIL: second","status":"failed"},
                {"id":step_ids[2],"title":"third","status":"ready"}
            ])
        );
        assert!(result.get("previous").is_none());
        assert_eq!(retry_task.status, TaskStatus::Running);
    }

    #[test]
    #[ignore = "requires uv and Python"]
    fn edit_file_example_proposes_pending_patch_without_writing() {
        let (directory, context) = context();
        let mut task = TaskItem::new("edit task");
        task.id = context.task_id.clone().unwrap();
        context.project.tasks.create(task).unwrap();
        fs::write(context.project.root.join("README.md"), "Praide project").unwrap();
        let sdk_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("sdk")
            .join("python");
        let script = sdk_dir.join("examples").join("edit_file.py");
        let mut child = Command::new("uv")
            .arg("run")
            .arg("--script")
            .arg(&script)
            .current_dir(&context.project.root)
            .env("PYTHONPATH", &sdk_dir)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("uv must be installed to run the ignored integration test");
        let mut reader = BufReader::new(child.stdout.take().unwrap());
        let mut input = child.stdin.take().unwrap();
        let mut line = String::new();
        loop {
            line.clear();
            if reader.read_line(&mut line).unwrap() == 0 {
                break;
            }
            let response = handle_line(&context, line.trim_end());
            serde_json::to_writer(&mut input, &response).unwrap();
            input.write_all(b"\n").unwrap();
            input.flush().unwrap();
        }
        drop(input);
        let status = child.wait().unwrap();
        let mut stderr = String::new();
        child
            .stderr
            .take()
            .unwrap()
            .read_to_string(&mut stderr)
            .unwrap();
        assert!(status.success(), "edit_file.py failed: {stderr}");
        assert_eq!(
            fs::read_to_string(context.project.root.join("README.md")).unwrap(),
            "Praide project"
        );
        let patches = context
            .project
            .root
            .join(".praide/runs")
            .join(&context.run_id)
            .join("patches");
        let count = fs::read_dir(patches).unwrap().count();
        assert_eq!(count, 1);
        drop(directory);
    }

    #[test]
    #[ignore = "requires uv and Python"]
    fn ask_example_runs_through_uv_against_fake_model_server() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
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
            let response_body = r#"{"choices":[{"message":{"content":"Hello from the test server."},"finish_reason":"stop"}],"usage":{"prompt_tokens":8,"completion_tokens":6}}"#;
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                response_body.len(),
                response_body
            )
            .unwrap();
            String::from_utf8_lossy(&request).into_owned()
        });
        let (directory, mut context) = context_with_registry(Registry::default());
        context.models = Arc::new(ModelBroker::with_default_client(
            Arc::new(Registry {
                models: vec![ModelEntry {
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
            Arc::new(ModelCallControl::default()),
            context.run_directory.clone(),
        ));
        let sdk_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("sdk")
            .join("python");
        let script = sdk_dir.join("examples").join("ask.py");
        let mut child = Command::new("uv")
            .arg("run")
            .arg("--script")
            .arg(&script)
            .current_dir(&context.project.root)
            .env("PYTHONPATH", &sdk_dir)
            .env("PRAIDE_RUN_ID", "run-id")
            .env("PRAIDE_API_VERSION", "1")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("uv must be installed to run the ignored integration test");
        let mut reader = BufReader::new(child.stdout.take().unwrap());
        let mut input = child.stdin.take().unwrap();
        let mut line = String::new();
        loop {
            line.clear();
            if reader.read_line(&mut line).unwrap() == 0 {
                break;
            }
            let response = handle_line(&context, line.trim_end());
            serde_json::to_writer(&mut input, &response).unwrap();
            input.write_all(b"\n").unwrap();
            input.flush().unwrap();
        }
        drop(input);
        let status = child.wait().unwrap();
        let mut stderr = String::new();
        child
            .stderr
            .take()
            .unwrap()
            .read_to_string(&mut stderr)
            .unwrap();
        let request = server.join().unwrap();
        assert!(status.success(), "ask.py failed: {stderr}");
        assert!(request.starts_with("POST /chat/completions"));
        assert_eq!(
            context.finish.lock().unwrap().as_ref().unwrap().outcome,
            RunOutcome::NeedsReview
        );
        drop(directory);
    }

    #[test]
    #[ignore = "requires uv and Python"]
    fn bundled_workflow_proposes_one_pending_patch_per_subtask_without_writing_files() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let replies = [
            r#"{"files":["first.txt"]}"#,
            r#"{"action":"edit","summary":"Update first file","edits":[{"op":"replace","path":"first.txt","search":"old","replace":"first"}]}"#,
            r#"{"files":["second.txt"]}"#,
            r#"{"action":"edit","summary":"Update second file","edits":[{"op":"replace","path":"second.txt","search":"old","replace":"second"}]}"#,
        ];
        let server = thread::spawn(move || {
            for reply in replies {
                let deadline = std::time::Instant::now() + Duration::from_secs(60);
                let (mut stream, _) = loop {
                    match listener.accept() {
                        Ok(connection) => break connection,
                        Err(error)
                            if error.kind() == std::io::ErrorKind::WouldBlock
                                && std::time::Instant::now() < deadline =>
                        {
                            thread::sleep(Duration::from_millis(10));
                        }
                        Err(error) => {
                            panic!("fake model server did not receive a request: {error}")
                        }
                    }
                };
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
                let response_body = json!({
                    "choices":[{
                        "message":{"content":reply},
                        "finish_reason":"stop"
                    }],
                    "usage":{"prompt_tokens":32,"completion_tokens":16}
                })
                .to_string();
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    response_body.len(),
                    response_body
                )
                .unwrap();
            }
        });

        let directory = tempdir().unwrap();
        let state = ProjectState::default();
        state.open(directory.path(), NoopSink).unwrap();
        let project = state.services().unwrap();
        let mut task = TaskItem::new("Implement both changes");
        task.sub_tasks = Some(vec![
            SubTask::new("Update the first file"),
            SubTask::new("Update the second file"),
        ]);
        let task = project.tasks.create(task).unwrap();
        let subtask_ids = task
            .sub_tasks
            .as_ref()
            .unwrap()
            .iter()
            .map(|subtask| subtask.id.clone())
            .collect::<Vec<_>>();
        let run_id = "bundled-workflow-integration";
        let task = project
            .tasks
            .start_with_run(&task.id, task.rev, run_id.into(), Actor::Ui)
            .unwrap();
        fs::write(project.root.join("first.txt"), "old first").unwrap();
        fs::write(project.root.join("second.txt"), "old second").unwrap();
        let original_first = fs::read(project.root.join("first.txt")).unwrap();
        let original_second = fs::read(project.root.join("second.txt")).unwrap();

        let run_directory = project.root.join(".praide/runs").join(run_id);
        let record = super::super::RunRecord {
            run_id: run_id.into(),
            task_id: Some(task.id.clone()),
            workflow: "bundled".into(),
            source: super::super::workflows::WorkflowSource::Bundled,
            script_hash: "test-hash".into(),
            started_at: 1,
            ended_at: None,
            outcome: None,
            reason: None,
            summary: None,
            steps: Vec::new(),
            task_snapshot: Default::default(),
            conversation_summary: None,
        };
        super::super::write_run_record(&run_directory, &record).unwrap();
        let sdk_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("sdk")
            .join("python");
        let script = sdk_dir.join("workflows").join("main.py");
        let mut child = Command::new("uv")
            .arg("run")
            .arg("--script")
            .arg(&script)
            .current_dir(&project.root)
            .env("PYTHONPATH", &sdk_dir)
            .env("PRAIDE_RUN_ID", run_id)
            .env("PRAIDE_API_VERSION", "1")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("uv must be installed to run the ignored integration test");
        let mut reader = BufReader::new(child.stdout.take().unwrap());
        let mut input = child.stdin.take().unwrap();
        let context = RpcContext {
            run_id: run_id.into(),
            task_id: Some(task.id.clone()),
            workflow: "bundled".into(),
            project: project.clone(),
            finish: Arc::new(Mutex::new(None)),
            record: Arc::new(Mutex::new(record)),
            run_directory: run_directory.clone(),
            sink: Arc::new(NoopSink),
            version_mismatch: Arc::new(AtomicBool::new(false)),
            trace_path: run_directory.join("trace.jsonl"),
            trace_bytes: AtomicU64::new(0),
            models: Arc::new(ModelBroker::with_default_client(
                Arc::new(Registry {
                    models: vec![ModelEntry {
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
                Arc::new(ModelCallControl::default()),
                run_directory.clone(),
            )),
        };
        let mut line = String::new();
        loop {
            line.clear();
            if reader.read_line(&mut line).unwrap() == 0 {
                break;
            }
            let response = handle_line(&context, line.trim_end());
            serde_json::to_writer(&mut input, &response).unwrap();
            input.write_all(b"\n").unwrap();
            input.flush().unwrap();
        }
        drop(input);
        let status = child.wait().unwrap();
        let mut stderr = String::new();
        child
            .stderr
            .take()
            .unwrap()
            .read_to_string(&mut stderr)
            .unwrap();
        server.join().unwrap();
        assert!(status.success(), "bundled workflow failed: {stderr}");
        assert!(!project.root.join(".praide/workflows").exists());
        assert_eq!(
            fs::read(project.root.join("first.txt")).unwrap(),
            original_first
        );
        assert_eq!(
            fs::read(project.root.join("second.txt")).unwrap(),
            original_second
        );
        assert_eq!(
            context.finish.lock().unwrap().as_ref().unwrap().outcome,
            RunOutcome::NeedsReview
        );

        let patches_directory = run_directory.join("patches");
        let patches = fs::read_dir(patches_directory)
            .unwrap()
            .map(|entry| {
                serde_json::from_slice::<Value>(&fs::read(entry.unwrap().path()).unwrap()).unwrap()
            })
            .collect::<Vec<_>>();
        assert_eq!(patches.len(), 2);
        assert!(patches.iter().all(|patch| patch["status"] == "pending"));
        let mut patch_subtasks = patches
            .iter()
            .map(|patch| patch["subtaskId"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>();
        let mut expected_subtasks = subtask_ids;
        patch_subtasks.sort();
        expected_subtasks.sort();
        assert_eq!(patch_subtasks, expected_subtasks);
        let current_task = project.tasks.get(&task.id).unwrap();
        let final_task = project
            .tasks
            .set_status(
                &task.id,
                TaskStatus::NeedsReview,
                current_task.rev,
                Actor::System,
            )
            .unwrap();
        assert_eq!(final_task.status, TaskStatus::NeedsReview);
        assert_eq!(
            final_task
                .sub_tasks
                .as_ref()
                .unwrap()
                .iter()
                .map(|subtask| subtask.status)
                .collect::<Vec<_>>(),
            [TaskStatus::NeedsReview, TaskStatus::NeedsReview]
        );
    }
}
