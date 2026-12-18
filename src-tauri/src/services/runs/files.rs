use crate::services::{
    project::{strip_windows_verbatim_prefix, ProjectServices},
    service_error::{now_ms, ChangeEvent, EventSink, ServiceError, ServiceErrorCode},
    storage::ensure_praide_dir,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
};

const DEFAULT_MAX_BYTES: u64 = 200_000;
const MAX_READ_BYTES: u64 = 1_000_000;
const MAX_FILE_BYTES: u64 = 5 * 1024 * 1024;
const DEFAULT_LIST_ENTRIES: usize = 200;
const MAX_LIST_ENTRIES: usize = 500;
const MAX_PATCH_EDITS: usize = 50;
const MAX_PATCH_FILES: usize = 20;
const MAX_PATCH_AFTER_BYTES: usize = 1_024 * 1_024;
const MAX_PATCH_TOTAL_EDITS: usize = MAX_PATCH_EDITS * 4;
const MAX_PATCH_TOTAL_FILES: usize = MAX_PATCH_FILES * 4;
const MAX_PATCH_TOTAL_AFTER_BYTES: usize = MAX_PATCH_AFTER_BYTES * 4;
const MAX_PATCHES_PER_RUN: usize = 100;
const PATCH_JOURNAL_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileRead {
    pub path: String,
    pub text: String,
    pub truncated: bool,
    pub bytes: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileEntry {
    pub name: String,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PatchStatus {
    Running,
    #[serde(alias = "written")]
    Pending,
    Applied,
    Discarded,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PatchInputKind {
    Task,
    Feedback,
    Message,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PatchAttachment {
    pub path: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RunFeedback {
    pub text: Option<String>,
    pub attachments: Option<Vec<PatchAttachment>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PatchInput {
    pub kind: PatchInputKind,
    pub text: String,
    pub task_rev: u64,
    pub task_hash: String,
    #[serde(default)]
    pub attachments: Vec<PatchAttachment>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PatchResultOutcome {
    NeedsReview,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PatchResult {
    pub outcome: PatchResultOutcome,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PatchOp {
    Create,
    Modify,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchFile {
    pub path: String,
    pub op: PatchOp,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_sha256: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    pub after: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchViewFile {
    pub path: String,
    pub op: PatchOp,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchView {
    pub id: String,
    pub run_id: String,
    pub task_id: Option<String>,
    pub rev: u64,
    pub attempt: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input: Option<PatchInput>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<PatchResult>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<u64>,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    pub status: PatchStatus,
    pub created_at: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub applied_at: Option<u64>,
    pub files: Vec<PatchViewFile>,
    pub steps: Vec<PatchStep>,
    pub proposed_edit_count: usize,
    pub journaled: bool,
}

impl PatchView {
    fn from_patch(patch: Patch, journaled: bool) -> Self {
        Self {
            id: patch.id,
            run_id: patch.run_id,
            task_id: patch.task_id,
            rev: patch.rev,
            attempt: patch.attempt,
            input: patch.input,
            result: patch.result,
            finished_at: patch.finished_at,
            title: patch.title,
            summary: patch.summary,
            status: patch.status,
            created_at: patch.created_at,
            applied_at: patch.applied_at,
            files: patch
                .files
                .into_iter()
                .map(|file| PatchViewFile {
                    path: file.path,
                    op: file.op,
                })
                .collect(),
            steps: patch.steps,
            proposed_edit_count: patch.proposed_edit_count,
            journaled,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchThinkingEntry {
    pub at: u64,
    pub subtask_id: Option<String>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchThinkingChunk {
    pub entries: Vec<PatchThinkingEntry>,
    pub next_offset: u64,
    pub reset: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PatchStepFile {
    pub path: String,
    pub op: PatchOp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchStep {
    pub subtask_id: String,
    pub started_at: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<PatchStepResult>,
    pub files: Vec<PatchStepFile>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PatchStepResult {
    pub outcome: crate::services::service_error::RunOutcome,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Patch {
    pub id: String,
    pub run_id: String,
    pub task_id: Option<String>,
    #[serde(default = "initial_patch_rev")]
    pub rev: u64,
    #[serde(default = "initial_patch_attempt")]
    pub attempt: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input: Option<PatchInput>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<PatchResult>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<u64>,
    #[serde(default)]
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    pub status: PatchStatus,
    pub created_at: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub applied_at: Option<u64>,
    #[serde(default)]
    pub files: Vec<PatchFile>,
    #[serde(default)]
    pub steps: Vec<PatchStep>,
    #[serde(default)]
    pub proposed_edit_count: usize,
}

impl Patch {
    pub fn summary(&self, journaled: bool) -> PatchSummary {
        PatchSummary {
            id: self.id.clone(),
            run_id: self.run_id.clone(),
            task_id: self.task_id.clone(),
            rev: self.rev,
            title: self.title.clone(),
            summary: self.summary.clone(),
            status: self.status,
            created_at: self.created_at,
            applied_at: self.applied_at,
            journaled,
        }
    }
}

fn initial_patch_rev() -> u64 {
    1
}

fn initial_patch_attempt() -> u32 {
    1
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PatchJournal {
    #[serde(default = "patch_journal_schema_version")]
    schema_version: u32,
    patch_id: String,
    created_directories: Vec<String>,
    created_files: Vec<String>,
    overwritten_empty_files: Vec<String>,
    edited_files: Vec<EditedFileJournal>,
    written_files: Vec<WrittenFileJournal>,
}

fn patch_journal_schema_version() -> u32 {
    PATCH_JOURNAL_SCHEMA_VERSION
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EditedFileJournal {
    path: String,
    original_sha256: String,
    snapshot: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WrittenFileJournal {
    path: String,
    sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchSummary {
    pub id: String,
    pub run_id: String,
    pub task_id: Option<String>,
    #[serde(default = "initial_patch_rev")]
    pub rev: u64,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    pub status: PatchStatus,
    pub created_at: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub applied_at: Option<u64>,
    #[serde(default)]
    pub journaled: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PatchListRecord {
    id: String,
    run_id: String,
    task_id: Option<String>,
    #[serde(default = "initial_patch_rev")]
    rev: u64,
    #[serde(default)]
    title: String,
    #[serde(default)]
    summary: Option<String>,
    status: PatchStatus,
    created_at: u64,
    #[serde(default)]
    applied_at: Option<u64>,
    #[serde(default)]
    files: Vec<PatchListFile>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PatchListFile {
    path: String,
    op: PatchOp,
    #[serde(default)]
    base_sha256: Option<serde::de::IgnoredAny>,
    #[serde(default)]
    before: Option<serde::de::IgnoredAny>,
    after: serde::de::IgnoredAny,
}

impl PatchListRecord {
    fn summary(self, journaled: bool) -> PatchSummary {
        for file in self.files {
            drop((
                file.path,
                file.op,
                file.base_sha256,
                file.before,
                file.after,
            ));
        }
        PatchSummary {
            id: self.id,
            run_id: self.run_id,
            task_id: self.task_id,
            rev: self.rev,
            title: self.title,
            summary: self.summary,
            status: self.status,
            created_at: self.created_at,
            applied_at: self.applied_at,
            journaled,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "op", rename_all = "lowercase", deny_unknown_fields)]
pub enum PatchEdit {
    Replace {
        path: String,
        search: String,
        replace: String,
    },
    Write {
        path: String,
        content: String,
    },
    #[serde(rename = "insert")]
    Insert {
        path: String,
        line: usize,
        expect: Option<String>,
        content: String,
    },
    #[serde(rename = "replace_lines")]
    ReplaceLines {
        path: String,
        start: usize,
        end: usize,
        expect: String,
        content: String,
    },
}

enum LineEdit {
    Insert {
        line: usize,
        expect: Option<String>,
    },
    Replace {
        start: usize,
        end: usize,
        expect: String,
    },
}

fn apply_line_edit(text: &str, edit: LineEdit, content: &str) -> Result<String, String> {
    let term = match text.find('\n') {
        Some(position) if position > 0 && text.as_bytes()[position - 1] == b'\r' => "\r\n",
        _ => "\n",
    };
    let mut lines: Vec<(String, String)> = Vec::new();
    let mut rest = text;
    while let Some(pos) = rest.find('\n') {
        let raw = &rest[..pos];
        let (body, ending) = raw
            .strip_suffix('\r')
            .map_or((raw, "\n"), |body| (body, "\r\n"));
        lines.push((body.to_owned(), ending.to_owned()));
        rest = &rest[pos + 1..];
    }
    if !rest.is_empty() {
        lines.push((rest.to_owned(), String::new()));
    }
    let additions_for = |content: &str, final_ending: bool| {
        if content.is_empty() {
            return Vec::new();
        }
        let normalized = content.replace("\r\n", "\n").replace('\r', "\n");
        let normalized = normalized.strip_suffix('\n').unwrap_or(&normalized);
        let parts: Vec<&str> = normalized.split('\n').collect();
        parts
            .iter()
            .enumerate()
            .map(|(index, line)| {
                let has_ending = index + 1 < parts.len() || final_ending;
                (
                    (*line).to_owned(),
                    if has_ending {
                        term.to_owned()
                    } else {
                        String::new()
                    },
                )
            })
            .collect::<Vec<_>>()
    };
    match edit {
        LineEdit::Insert { line, expect } => {
            if content.is_empty() {
                return Err("insert content must not be empty".into());
            }
            if line == 0 || line > lines.len() + 1 {
                return Err(format!("line {line} is out of range"));
            }
            if line <= lines.len() && expect.is_none() {
                return Err("expect is required unless inserting at end of file".into());
            }
            if let Some(expected) = expect {
                let actual = lines.get(line - 1).map(|x| x.0.as_str()).unwrap_or("");
                let expected = expected.replace("\r\n", "\n");
                if actual != expected.strip_suffix('\r').unwrap_or(&expected) {
                    return Err(format!(
                        "line guard mismatch: actual '{}'",
                        truncate_line(actual)
                    ));
                }
            }
            let at = line - 1;
            let mut additions = additions_for(content, text.is_empty() || text.ends_with('\n'));
            if at > 0 && lines.get(at - 1).is_some_and(|x| x.1.is_empty()) {
                lines[at - 1].1 = term.to_owned();
            }
            if !additions.is_empty()
                && additions.last().is_some_and(|x| x.1.is_empty())
                && at < lines.len()
            {
                additions.last_mut().unwrap().1 = term.to_owned();
            }
            lines.splice(at..at, additions);
        }
        LineEdit::Replace { start, end, expect } => {
            if start == 0 || start > end || end > lines.len() {
                return Err(format!("line range {start}..={end} is out of range"));
            }
            let actual = lines[start - 1..end]
                .iter()
                .map(|x| x.0.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            let expect = expect.replace("\r\n", "\n");
            if actual != expect.strip_suffix('\r').unwrap_or(&expect) {
                return Err(format!(
                    "line guard mismatch: actual '{}'",
                    truncate_line(&actual)
                ));
            }
            let insertion = start - 1;
            let ending = lines.get(end - 1).map(|x| x.1.clone()).unwrap_or_default();
            let mut additions = additions_for(content, !ending.is_empty());
            if !additions.is_empty() && additions.last().is_some_and(|x| x.1.is_empty()) {
                additions.last_mut().unwrap().1 = ending;
            }
            lines.splice(insertion..end, additions);
        }
    }
    Ok(lines
        .into_iter()
        .map(|(body, ending)| format!("{body}{ending}"))
        .collect())
}

fn truncate_line(line: &str) -> String {
    let mut value: String = line.chars().take(200).collect();
    if line.chars().count() > 200 {
        value.push_str("...");
    }
    value
}

pub fn sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn validation_path(path: &str) -> ServiceError {
    ServiceError::validation(format!("Path denied: {path}"))
}

fn secret_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower == ".env"
        || lower.starts_with(".env.")
        || lower == ".npmrc"
        || lower == ".pypirc"
        || (lower.starts_with("id_rsa") || lower.starts_with("id_ed25519"))
        || lower.ends_with(".pem")
        || lower.ends_with(".key")
        || lower.ends_with(".p12")
        || lower.ends_with(".pfx")
}

fn windows_component_invalid(name: &str) -> bool {
    if name.contains(':') || name.ends_with('.') || name.ends_with(' ') {
        return true;
    }
    let stem = name
        .split_once('.')
        .map(|(stem, _)| stem)
        .unwrap_or(name)
        .to_ascii_lowercase();
    matches!(stem.as_str(), "con" | "prn" | "aux" | "nul")
        || (stem.len() == 4
            && (stem.starts_with("com") || stem.starts_with("lpt"))
            && stem.as_bytes()[3].is_ascii_digit())
}

fn denied_component(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower == ".git" || lower == ".praide" || secret_name(name) || windows_component_invalid(name)
}

#[cfg(test)]
pub fn is_denied_name(name: &str) -> bool {
    secret_name(name)
}

pub fn resolve_in_project(root: &Path, rel: &str) -> Result<(PathBuf, String), ServiceError> {
    if rel.is_empty() || rel.contains('\0') {
        return Err(validation_path(rel));
    }
    let slash = rel.replace('\\', "/");
    if slash.starts_with('/') || slash.starts_with("//") {
        return Err(validation_path(rel));
    }
    if slash.as_bytes().get(1) == Some(&b':') || slash.contains(':') {
        return Err(validation_path(rel));
    }
    let parts = slash.split('/');
    let mut relative = PathBuf::new();
    for part in parts {
        if part.is_empty() {
            continue;
        }
        if part == ".." {
            return Err(validation_path(rel));
        }
        if denied_component(part) {
            return Err(validation_path(rel));
        }
        relative.push(part);
    }
    if relative.as_os_str().is_empty() {
        return Err(validation_path(rel));
    }
    let root_normalized = PathBuf::from(strip_windows_verbatim_prefix(
        &root
            .canonicalize()
            .unwrap_or_else(|_| root.to_path_buf())
            .to_string_lossy(),
    ));
    let target = root_normalized.join(&relative);
    let mut component_path = root_normalized.clone();
    for component in relative.components() {
        component_path.push(component.as_os_str());
        match fs::symlink_metadata(&component_path) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                let resolved = component_path
                    .canonicalize()
                    .map_err(|_| validation_path(rel))?;
                let resolved =
                    PathBuf::from(strip_windows_verbatim_prefix(&resolved.to_string_lossy()));
                if !resolved.starts_with(&root_normalized) {
                    return Err(validation_path(rel));
                }
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(ServiceError::new(ServiceErrorCode::Io, error.to_string())),
        }
    }
    let target_normalized = if target.exists() {
        PathBuf::from(strip_windows_verbatim_prefix(
            &target
                .canonicalize()
                .map_err(|error| ServiceError::new(ServiceErrorCode::Io, error.to_string()))?
                .to_string_lossy(),
        ))
    } else {
        let mut ancestor = target.as_path();
        let mut missing = Vec::new();
        while !ancestor.exists() {
            if let Some(name) = ancestor.file_name() {
                missing.push(name.to_os_string());
            }
            if let Some(parent) = ancestor.parent() {
                ancestor = parent;
            } else {
                break;
            }
        }
        let canonical_ancestor = ancestor
            .canonicalize()
            .map_err(|error| ServiceError::new(ServiceErrorCode::Io, error.to_string()))?;
        let mut resolved = PathBuf::from(strip_windows_verbatim_prefix(
            &canonical_ancestor.to_string_lossy(),
        ));
        for component in missing.iter().rev() {
            resolved.push(component);
        }
        resolved
    };
    if !target_normalized.starts_with(&root_normalized) {
        return Err(validation_path(rel));
    }
    if let Ok(canonical_relative) = target_normalized.strip_prefix(&root_normalized) {
        for component in canonical_relative.components() {
            if let Some(name) = component.as_os_str().to_str() {
                if denied_component(name) {
                    return Err(validation_path(rel));
                }
            }
        }
    }
    let display = relative.to_string_lossy().replace('\\', "/");
    Ok((target_normalized, display))
}

pub fn validate_feedback(
    root: &Path,
    feedback: RunFeedback,
) -> Result<(String, Vec<PatchAttachment>), ServiceError> {
    let text = feedback.text.unwrap_or_default();
    let attachments = feedback.attachments.unwrap_or_default();
    if text.is_empty() && attachments.is_empty() {
        return Err(ServiceError::validation(
            "Feedback must contain text or attachments",
        ));
    }
    if text.len() > super::MAX_PATCH_STORED_TEXT_BYTES {
        return Err(ServiceError::validation(
            "Feedback text exceeds 1,000,000 bytes",
        ));
    }
    if attachments.len() > 20 {
        return Err(ServiceError::validation(
            "Feedback may contain at most 20 attachments",
        ));
    }

    let mut paths = std::collections::BTreeSet::new();
    let mut validated = Vec::with_capacity(attachments.len());
    for attachment in attachments {
        let (path, display) = resolve_in_project(root, &attachment.path)
            .map_err(|_| ServiceError::validation("Feedback attachment path is invalid"))?;
        let metadata = fs::metadata(&path).map_err(|_| {
            ServiceError::validation("Feedback attachment must be an existing file")
        })?;
        if !metadata.is_file() {
            return Err(ServiceError::validation(
                "Feedback attachment must be an existing file",
            ));
        }
        let key = patch_path_key(&path);
        if !paths.insert(key) {
            return Err(ServiceError::validation(
                "Feedback attachment paths must be unique",
            ));
        }
        validated.push(PatchAttachment { path: display });
    }
    Ok((text, validated))
}

pub fn read_file(root: &Path, rel: &str, max_bytes: Option<u64>) -> Result<FileRead, ServiceError> {
    let (path, display) = resolve_in_project(root, rel)?;
    let metadata = fs::metadata(&path).map_err(|error| {
        let code = if error.kind() == std::io::ErrorKind::NotFound {
            ServiceErrorCode::NotFound
        } else {
            ServiceErrorCode::Io
        };
        ServiceError::new(code, error.to_string())
    })?;
    if !metadata.is_file() {
        return Err(ServiceError::validation("Path is not a file"));
    }
    if metadata.len() > MAX_FILE_BYTES {
        return Err(ServiceError::validation("binary or too large"));
    }
    let bytes = fs::read(&path)
        .map_err(|error| ServiceError::new(ServiceErrorCode::Io, error.to_string()))?;
    if bytes.iter().take(8192).any(|byte| *byte == 0) {
        return Err(ServiceError::validation("binary or too large"));
    }
    let limit = max_bytes
        .unwrap_or(DEFAULT_MAX_BYTES)
        .clamp(1, MAX_READ_BYTES);
    let read_len = (bytes.len() as u64).min(limit) as usize;
    let text = String::from_utf8_lossy(&bytes[..read_len]).into_owned();
    Ok(FileRead {
        path: display,
        text,
        truncated: read_len < bytes.len(),
        bytes: bytes.len() as u64,
        sha256: sha256(&bytes),
    })
}

pub fn list_files(
    root: &Path,
    rel: &str,
    max_entries: Option<u64>,
) -> Result<Vec<FileEntry>, ServiceError> {
    let path = if rel.is_empty() {
        root.to_path_buf()
    } else {
        resolve_in_project(root, rel)?.0
    };
    let metadata = fs::metadata(&path).map_err(|error| {
        ServiceError::new(
            if error.kind() == std::io::ErrorKind::NotFound {
                ServiceErrorCode::NotFound
            } else {
                ServiceErrorCode::Io
            },
            error.to_string(),
        )
    })?;
    if !metadata.is_dir() {
        return Err(ServiceError::validation("Path is not a directory"));
    }
    let limit = max_entries
        .unwrap_or(DEFAULT_LIST_ENTRIES as u64)
        .clamp(1, MAX_LIST_ENTRIES as u64) as usize;
    let mut entries = Vec::new();
    for entry in fs::read_dir(&path)
        .map_err(|error| ServiceError::new(ServiceErrorCode::Io, error.to_string()))?
    {
        let entry =
            entry.map_err(|error| ServiceError::new(ServiceErrorCode::Io, error.to_string()))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if denied_component(&name) {
            continue;
        }
        if resolve_in_project(root, &name).is_err() {
            continue;
        }
        let metadata = entry.metadata().ok();
        let kind = if metadata.as_ref().is_some_and(|item| item.is_dir()) {
            "dir"
        } else {
            "file"
        };
        let size = if kind == "file" {
            Some(metadata.as_ref().map(|item| item.len()).unwrap_or(0))
        } else {
            None
        };
        entries.push(FileEntry {
            name,
            kind: kind.into(),
            size,
        });
    }
    entries.sort_by(|left, right| left.name.cmp(&right.name));
    entries.truncate(limit);
    Ok(entries)
}

fn read_text_file(path: &Path) -> Result<(Vec<u8>, String), ServiceError> {
    let bytes = fs::read(path)
        .map_err(|error| ServiceError::new(ServiceErrorCode::Io, error.to_string()))?;
    if bytes.len() > MAX_FILE_BYTES as usize || bytes.iter().take(8192).any(|byte| *byte == 0) {
        return Err(ServiceError::validation("binary or too large"));
    }
    Ok((bytes.clone(), String::from_utf8_lossy(&bytes).into_owned()))
}

fn text_is_allowed(content: &str) -> bool {
    !content.as_bytes().iter().take(8192).any(|byte| *byte == 0)
        && content.len() <= MAX_FILE_BYTES as usize
}

pub(crate) fn atomic_json<T: Serialize>(path: &Path, value: &T) -> Result<(), ServiceError> {
    let parent = path.parent().unwrap();
    fs::create_dir_all(parent)
        .map_err(|error| ServiceError::new(ServiceErrorCode::Io, error.to_string()))?;
    let temp = parent.join(format!(".patch.{}.tmp", uuid::Uuid::new_v4()));
    let bytes = serde_json::to_vec_pretty(value)
        .map_err(|error| ServiceError::new(ServiceErrorCode::Io, error.to_string()))?;
    let result = (|| {
        let mut file = fs::File::create(&temp)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        replace_file(&temp, path)
    })();
    if let Err(error) = result {
        let _ = fs::remove_file(&temp);
        return Err(ServiceError::new(ServiceErrorCode::Io, error.to_string()));
    }
    Ok(())
}

fn patch_directory(project: &ProjectServices, run_id: &str) -> PathBuf {
    project
        .root
        .join(".praide/runs")
        .join(run_id)
        .join("patches")
}

pub fn create_running_patch_at(
    project: &ProjectServices,
    run_id: &str,
    task: &crate::types::task::TaskItem,
    index: usize,
    input: PatchInput,
    sink: &dyn EventSink,
) -> Result<Patch, ServiceError> {
    create_running_patch_for_owner(project, run_id, Some(&task.id), index, input, sink)
}

pub fn create_running_patch_for_owner(
    project: &ProjectServices,
    run_id: &str,
    task_id: Option<&str>,
    index: usize,
    input: PatchInput,
    sink: &dyn EventSink,
) -> Result<Patch, ServiceError> {
    let directory = patch_directory(project, run_id);
    ensure_praide_dir(&project.root)
        .and_then(|_| fs::create_dir_all(&directory))
        .map_err(|error| ServiceError::new(ServiceErrorCode::Io, error.to_string()))?;
    let entries = fs::read_dir(&directory)
        .map_err(|error| ServiceError::new(ServiceErrorCode::Io, error.to_string()))?;
    let existing = entries
        .filter_map(Result::ok)
        .filter(|entry| numeric_patch_record(&entry.path()))
        .count();
    if existing >= MAX_PATCHES_PER_RUN {
        return Err(ServiceError::validation(
            "Run has reached the 100 patch limit",
        ));
    }

    let patch = Patch {
        id: uuid::Uuid::new_v4().to_string(),
        run_id: run_id.to_owned(),
        task_id: task_id.map(str::to_owned),
        rev: initial_patch_rev(),
        attempt: initial_patch_attempt(),
        input: Some(input),
        result: None,
        finished_at: None,
        title: String::new(),
        summary: None,
        status: PatchStatus::Running,
        created_at: now_ms(),
        applied_at: None,
        files: Vec::new(),
        steps: Vec::new(),
        proposed_edit_count: 0,
    };
    super::validate_record_text(None, Some(&patch))?;
    let path = directory.join(format!("{index}.json"));
    if path.exists() {
        return Err(ServiceError::new(
            ServiceErrorCode::Corrupt,
            "Run already has a patch record at the next index",
        ));
    }
    atomic_json(&path, &patch)?;
    sink.emit(ChangeEvent::PatchCreated(patch_summary_for_path(
        &patch, &path,
    )?));
    Ok(patch)
}

pub fn reopen_failed_patch(
    project: &ProjectServices,
    run_id: &str,
    patch_id: &str,
    input: PatchInput,
    has_journal: bool,
    sink: &dyn EventSink,
) -> Result<Patch, ServiceError> {
    let (mut patch, path) = patch_path(project, run_id, patch_id)?;
    if patch.status != PatchStatus::Failed {
        return Err(ServiceError::new(
            ServiceErrorCode::InvalidTransition,
            "Only failed patches can be reopened",
        ));
    }
    patch.status = PatchStatus::Running;
    patch.attempt = patch
        .attempt
        .checked_add(1)
        .ok_or_else(|| ServiceError::validation("Patch attempt count is exhausted"))?;
    patch.input = Some(input);
    patch.result = None;
    patch.finished_at = None;
    if !has_journal {
        patch.files.clear();
        patch.steps.clear();
        patch.proposed_edit_count = 0;
        if let Some(index) = path.file_stem().and_then(|stem| stem.to_str()) {
            let thinking_path = path.with_file_name(format!("{index}.thinking.jsonl"));
            match fs::remove_file(&thinking_path) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => {
                    return Err(ServiceError::new(ServiceErrorCode::Io, error.to_string()));
                }
            }
        }
    }
    patch.rev += 1;
    super::validate_record_text(None, Some(&patch))?;
    atomic_json(&path, &patch)?;
    sink.emit(ChangeEvent::PatchUpdated(patch_summary_for_path(
        &patch, &path,
    )?));
    Ok(patch)
}

fn running_patch_path(
    project: &ProjectServices,
    run_id: &str,
) -> Result<(Patch, PathBuf), ServiceError> {
    let directory = patch_directory(project, run_id);
    let entries = fs::read_dir(&directory)
        .map_err(|error| ServiceError::new(ServiceErrorCode::Io, error.to_string()))?;
    let mut running = None;
    for entry in entries {
        let entry =
            entry.map_err(|error| ServiceError::new(ServiceErrorCode::Io, error.to_string()))?;
        if !numeric_patch_record(&entry.path()) {
            continue;
        }
        let bytes = fs::read(entry.path())
            .map_err(|error| ServiceError::new(ServiceErrorCode::Io, error.to_string()))?;
        let patch: Patch = serde_json::from_slice(&bytes)
            .map_err(|error| ServiceError::new(ServiceErrorCode::Corrupt, error.to_string()))?;
        if patch.run_id == run_id && patch.status == PatchStatus::Running {
            if running.is_some() {
                return Err(ServiceError::new(
                    ServiceErrorCode::Corrupt,
                    "Run has more than one running patch",
                ));
            }
            running = Some((patch, entry.path()));
        }
    }
    running.ok_or_else(|| {
        ServiceError::new(
            ServiceErrorCode::InvalidTransition,
            "Run has no current running patch",
        )
    })
}

pub fn append_patch_thinking(
    project: &ProjectServices,
    run_id: &str,
    text: &str,
) -> Result<(), ServiceError> {
    if text.is_empty() {
        return Err(ServiceError::validation(
            "patch.thinking text must be non-empty",
        ));
    }
    let (_patch, patch_path) = running_patch_path(project, run_id)?;
    let subtask_id = _patch
        .steps
        .iter()
        .rfind(|step| step.finished_at.is_none())
        .map(|step| step.subtask_id.clone());
    let thinking_path = patch_thinking_path(&patch_path)?;
    let line = serde_json::to_vec(&serde_json::json!({
        "at": now_ms(),
        "subtaskId": subtask_id,
        "text": text,
    }))
    .map_err(|error| ServiceError::new(ServiceErrorCode::Io, error.to_string()))?;
    let mut line = line;
    line.push(b'\n');
    let existing_len = match fs::metadata(&thinking_path) {
        Ok(metadata) => metadata.len(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => 0,
        Err(error) => return Err(ServiceError::new(ServiceErrorCode::Io, error.to_string())),
    };
    let ceiling = (super::MAX_PATCH_STORED_TEXT_BYTES * 4) as u64;
    if existing_len.saturating_add(line.len() as u64) > ceiling {
        return Err(ServiceError::validation(
            "Patch thinking exceeds 4,000,000 bytes",
        ));
    }
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&thinking_path)
        .map_err(|error| ServiceError::new(ServiceErrorCode::Io, error.to_string()))?;
    file.write_all(&line)
        .map_err(|error| ServiceError::new(ServiceErrorCode::Io, error.to_string()))
}

fn persist_running_patch(
    mut patch: Patch,
    path: &Path,
    sink: &dyn EventSink,
) -> Result<Patch, ServiceError> {
    patch.rev += 1;
    super::validate_record_text(None, Some(&patch))?;
    atomic_json(path, &patch)?;
    sink.emit(ChangeEvent::PatchUpdated(patch_summary_for_path(
        &patch, path,
    )?));
    Ok(patch)
}

pub fn finish_running_patch(
    project: &ProjectServices,
    run_id: &str,
    outcome: crate::services::service_error::RunOutcome,
    reason: Option<String>,
    summary: Option<String>,
    sink: &dyn EventSink,
) -> Result<(), ServiceError> {
    let (mut patch, path) = running_patch_path(project, run_id)?;
    let failed = outcome == crate::services::service_error::RunOutcome::Failed;
    patch.status = if failed {
        PatchStatus::Failed
    } else if patch.files.is_empty() {
        patch.applied_at = Some(now_ms());
        PatchStatus::Applied
    } else {
        PatchStatus::Pending
    };
    patch.result = Some(PatchResult {
        outcome: if failed {
            PatchResultOutcome::Failed
        } else {
            PatchResultOutcome::NeedsReview
        },
        summary,
        reason,
    });
    patch.finished_at = Some(now_ms());
    patch.rev += 1;
    super::validate_record_text(None, Some(&patch))?;
    atomic_json(&path, &patch)?;
    sink.emit(ChangeEvent::PatchUpdated(patch_summary_for_path(
        &patch, &path,
    )?));
    Ok(())
}

pub fn start_patch_step(
    project: &ProjectServices,
    run_id: &str,
    subtask_id: &str,
    started_at: u64,
    sink: &dyn EventSink,
) -> Result<(), ServiceError> {
    let (mut patch, path) = running_patch_path(project, run_id)?;
    if patch.steps.iter().any(|step| step.finished_at.is_none()) {
        return Err(ServiceError::validation("finish the current step first"));
    }
    patch.steps.push(PatchStep {
        subtask_id: subtask_id.to_owned(),
        started_at,
        finished_at: None,
        result: None,
        files: Vec::new(),
    });
    persist_running_patch(patch, &path, sink)?;
    Ok(())
}

pub fn finish_patch_step(
    project: &ProjectServices,
    run_id: &str,
    subtask_id: &str,
    outcome: crate::services::service_error::RunOutcome,
    summary: Option<String>,
    reason: Option<String>,
    finished_at: u64,
    sink: &dyn EventSink,
) -> Result<(), ServiceError> {
    let (mut patch, path) = running_patch_path(project, run_id)?;
    let step = patch
        .steps
        .iter_mut()
        .rfind(|step| step.finished_at.is_none())
        .ok_or_else(|| ServiceError::validation("there is no open step to finish"))?;
    if step.subtask_id != subtask_id {
        return Err(ServiceError::validation(
            "subtaskId does not match the open step",
        ));
    }
    step.finished_at = Some(finished_at);
    step.result = Some(PatchStepResult {
        outcome,
        summary,
        reason,
    });
    persist_running_patch(patch, &path, sink)?;
    Ok(())
}

pub fn close_running_patch_step(
    project: &ProjectServices,
    run_id: &str,
    subtask_id: &str,
    reason: &str,
    sink: &dyn EventSink,
) -> Result<(), ServiceError> {
    let (mut patch, path) = running_patch_path(project, run_id)?;
    let Some(step) = patch
        .steps
        .iter_mut()
        .rfind(|step| step.finished_at.is_none())
    else {
        return Ok(());
    };
    if step.subtask_id != subtask_id {
        return Err(ServiceError::new(
            ServiceErrorCode::Corrupt,
            "Open patch step does not match the run step",
        ));
    }
    step.finished_at = Some(now_ms());
    step.result = Some(PatchStepResult {
        outcome: crate::services::service_error::RunOutcome::Failed,
        summary: None,
        reason: Some(reason.to_owned()),
    });
    persist_running_patch(patch, &path, sink)?;
    Ok(())
}

fn validate_patch_id(id: &str) -> Result<(), ServiceError> {
    if (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    {
        Ok(())
    } else {
        Err(ServiceError::validation(
            "Patch id must match [A-Za-z0-9-]{1,64}",
        ))
    }
}

fn numeric_patch_record(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension == "json")
        && path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .is_some_and(|stem| !stem.is_empty() && stem.bytes().all(|byte| byte.is_ascii_digit()))
}

fn patch_journal_id(path: &Path) -> Option<&str> {
    path.file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_suffix(".journal.json"))
}

fn patch_summary_for_path(patch: &Patch, patch_path: &Path) -> Result<PatchSummary, ServiceError> {
    let journal_path = patch_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(format!("{}.journal.json", patch.id));
    let journaled = match fs::symlink_metadata(journal_path) {
        Ok(_) => true,
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => return Err(ServiceError::new(ServiceErrorCode::Io, error.to_string())),
    };
    Ok(patch.summary(journaled))
}

fn patch_path_key(path: &Path) -> String {
    let path = strip_windows_verbatim_prefix(&path.to_string_lossy()).replace('\\', "/");
    if cfg!(windows) {
        path.to_lowercase()
    } else {
        path
    }
}

fn reject_pending_overlap(project: &ProjectServices, patch: &Patch) -> Result<(), ServiceError> {
    let directory = patch_directory(project, &patch.run_id);
    let entries = fs::read_dir(&directory)
        .map_err(|error| ServiceError::new(ServiceErrorCode::Io, error.to_string()))?;
    let mut new_paths = std::collections::HashMap::new();
    for file in &patch.files {
        let (target, _) = resolve_in_project(&project.root, &file.path)?;
        new_paths.insert(patch_path_key(&target), file.path.as_str());
    }

    for entry in entries {
        let entry =
            entry.map_err(|error| ServiceError::new(ServiceErrorCode::Io, error.to_string()))?;
        if !numeric_patch_record(&entry.path()) {
            continue;
        }
        let bytes = fs::read(entry.path())
            .map_err(|error| ServiceError::new(ServiceErrorCode::Io, error.to_string()))?;
        let other: Patch = serde_json::from_slice(&bytes)
            .map_err(|error| ServiceError::new(ServiceErrorCode::Corrupt, error.to_string()))?;
        if other.id == patch.id || other.status != PatchStatus::Pending {
            continue;
        }
        for file in &other.files {
            let (target, _) = resolve_in_project(&project.root, &file.path)?;
            if new_paths.contains_key(&patch_path_key(&target)) {
                return Err(ServiceError::new(
                    ServiceErrorCode::PatchConflict,
                    format!("Pending patch already touches {}", file.path),
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
pub fn propose(
    project: &ProjectServices,
    run_id: &str,
    task_id: &str,
    _run_directory: &Path,
    edits: Vec<PatchEdit>,
    title: &str,
    summary: Option<String>,
    sink: &dyn EventSink,
) -> Result<Patch, ServiceError> {
    let patch_directory = patch_directory(project, run_id);
    if !patch_directory.exists()
        || matches!(
            running_patch_path(project, run_id),
            Err(ServiceError {
                code: ServiceErrorCode::InvalidTransition,
                ..
            })
        )
    {
        create_test_running_patch(project, run_id, task_id)?;
    }
    let patch = propose_patch(
        project,
        run_id,
        task_id,
        _run_directory,
        edits,
        title,
        summary,
        sink,
    )?;
    finish_running_patch(
        project,
        run_id,
        crate::services::service_error::RunOutcome::NeedsReview,
        None,
        None,
        sink,
    )?;
    patch_get(project, run_id, &patch.id)
}

#[cfg(test)]
pub fn propose_with_edit_count(
    project: &ProjectServices,
    run_id: &str,
    task_id: &str,
    run_directory: &Path,
    edits: Vec<PatchEdit>,
    title: &str,
    summary: Option<String>,
    sink: &dyn EventSink,
    edit_count: &mut usize,
) -> Result<Patch, ServiceError> {
    let patch = propose_patch(
        project,
        run_id,
        task_id,
        run_directory,
        edits,
        title,
        summary,
        sink,
    )?;
    *edit_count = patch.proposed_edit_count;
    Ok(patch)
}

#[cfg(test)]
fn create_test_running_patch(
    project: &ProjectServices,
    run_id: &str,
    task_id: &str,
) -> Result<(), ServiceError> {
    let directory = patch_directory(project, run_id);
    ensure_praide_dir(&project.root)
        .and_then(|_| fs::create_dir_all(&directory))
        .map_err(|error| ServiceError::new(ServiceErrorCode::Io, error.to_string()))?;
    let entries = fs::read_dir(&directory)
        .map_err(|error| ServiceError::new(ServiceErrorCode::Io, error.to_string()))?;
    let existing = entries
        .filter_map(Result::ok)
        .filter(|entry| numeric_patch_record(&entry.path()))
        .count();
    if existing >= MAX_PATCHES_PER_RUN {
        return Err(ServiceError::validation(
            "Run has reached the 100 patch limit",
        ));
    }
    let mut index = 1usize;
    while directory.join(format!("{index}.json")).exists() {
        index += 1;
    }
    let patch = Patch {
        id: uuid::Uuid::new_v4().to_string(),
        run_id: run_id.to_owned(),
        task_id: Some(task_id.to_owned()),
        rev: initial_patch_rev(),
        attempt: initial_patch_attempt(),
        input: None,
        result: None,
        finished_at: None,
        title: String::new(),
        summary: None,
        status: PatchStatus::Running,
        created_at: now_ms(),
        applied_at: None,
        files: Vec::new(),
        steps: Vec::new(),
        proposed_edit_count: 0,
    };
    atomic_json(&directory.join(format!("{index}.json")), &patch)
}

pub fn propose_patch(
    project: &ProjectServices,
    run_id: &str,
    task_id: &str,
    _run_directory: &Path,
    edits: Vec<PatchEdit>,
    title: &str,
    summary: Option<String>,
    sink: &dyn EventSink,
) -> Result<Patch, ServiceError> {
    propose_patch_for_owner(
        project,
        run_id,
        Some(task_id),
        _run_directory,
        edits,
        title,
        summary,
        sink,
    )
}

pub fn propose_patch_for_owner(
    project: &ProjectServices,
    run_id: &str,
    task_id: Option<&str>,
    _run_directory: &Path,
    edits: Vec<PatchEdit>,
    title: &str,
    summary: Option<String>,
    sink: &dyn EventSink,
) -> Result<Patch, ServiceError> {
    if edits.is_empty() || edits.len() > MAX_PATCH_EDITS {
        return Err(ServiceError::validation("Patch must contain 1 to 50 edits"));
    }
    let (mut patch, path) = running_patch_path(project, run_id)?;
    let total_edits = patch
        .proposed_edit_count
        .checked_add(edits.len())
        .ok_or_else(|| ServiceError::validation("Patch must contain at most 200 edits"))?;
    if total_edits > MAX_PATCH_TOTAL_EDITS {
        return Err(ServiceError::validation(
            "Patch must contain at most 200 edits",
        ));
    }

    if patch.task_id.as_deref() != task_id {
        return Err(ServiceError::new(
            ServiceErrorCode::Corrupt,
            "Running patch does not belong to this task",
        ));
    }
    let journal_path = patch_journal_path(project, run_id, &patch.id);
    let previous_journal = match fs::symlink_metadata(&journal_path) {
        Ok(_) if patch.files.is_empty() => {
            return Err(ServiceError::new(
                ServiceErrorCode::Corrupt,
                "Running patch has a journal without file entries",
            ))
        }
        Ok(_) => Some(read_patch_journal(project, run_id, &patch)?),
        Err(error) if error.kind() == io::ErrorKind::NotFound && patch.files.is_empty() => None,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(ServiceError::new(
                ServiceErrorCode::Corrupt,
                "Running patch journal is missing",
            ))
        }
        Err(error) => {
            return Err(ServiceError::new(
                ServiceErrorCode::Corrupt,
                format!("Patch write journal is unreadable: {error}"),
            ))
        }
    };

    let mut distinct = std::collections::BTreeSet::new();
    for edit in &edits {
        let rel = match edit {
            PatchEdit::Replace { path, .. } => path.as_str(),
            PatchEdit::Write { path, .. } => path.as_str(),
            PatchEdit::Insert { path, .. } => path.as_str(),
            PatchEdit::ReplaceLines { path, .. } => path.as_str(),
        };
        distinct.insert(rel.to_string());
    }
    if distinct.len() > MAX_PATCH_FILES {
        return Err(ServiceError::validation(
            "Patch must contain at most 20 distinct files",
        ));
    }

    let mut text_by_path: std::collections::BTreeMap<
        String,
        (PathBuf, PatchOp, Option<String>, Option<String>, String),
    > = std::collections::BTreeMap::new();
    for (index, edit) in edits.into_iter().enumerate() {
        let (rel, search, replace, content, is_replace, line_edit) = match edit {
            PatchEdit::Replace {
                path,
                search,
                replace,
            } => (path, Some(search), Some(replace), None, true, None),
            PatchEdit::Write { path, content } => (path, None, None, Some(content), false, None),
            PatchEdit::Insert {
                path,
                line,
                expect,
                content,
            } => (
                path,
                None,
                None,
                Some(content),
                false,
                Some(LineEdit::Insert { line, expect }),
            ),
            PatchEdit::ReplaceLines {
                path,
                start,
                end,
                expect,
                content,
            } => (
                path,
                None,
                None,
                Some(content),
                false,
                Some(LineEdit::Replace { start, end, expect }),
            ),
        };
        let operation = index + 1;
        let operation_name = match &line_edit {
            Some(LineEdit::Insert { .. }) => "Insert",
            Some(LineEdit::Replace { .. }) => "ReplaceLines",
            None if is_replace => "Replace",
            _ => "Write",
        };
        let (path, display) = resolve_in_project(&project.root, &rel)
            .map_err(|error| edit_operation_error(operation, operation_name, &rel, error))?;
        if path.exists() {
            read_text_file(&path)
                .map_err(|error| edit_operation_error(operation, operation_name, &rel, error))?;
        }
        let already_staged = text_by_path.contains_key(&display);
        let initial_bytes = if !already_staged && path.exists() {
            Some(fs::read(&path).map_err(|error| {
                edit_operation_error(
                    operation,
                    operation_name,
                    &rel,
                    ServiceError::new(ServiceErrorCode::Io, error.to_string()),
                )
            })?)
        } else {
            None
        };
        let entry = text_by_path.entry(display.clone()).or_insert_with(|| {
            if let Some(bytes) = initial_bytes {
                let before = String::from_utf8_lossy(&bytes).into_owned();
                (
                    path.clone(),
                    PatchOp::Modify,
                    Some(sha256(&bytes)),
                    Some(before.clone()),
                    before,
                )
            } else {
                (path.clone(), PatchOp::Create, None, None, String::new())
            }
        });
        if let Some(line_edit) = line_edit {
            if !already_staged && !path.is_file() {
                return Err(edit_operation_error(
                    operation,
                    operation_name,
                    &rel,
                    ServiceError::validation(format!("Line edit file must exist: {display}")),
                ));
            }
            entry.4 =
                apply_line_edit(&entry.4, line_edit, &content.unwrap()).map_err(|message| {
                    edit_operation_error(
                        operation,
                        operation_name,
                        &rel,
                        ServiceError::validation(message),
                    )
                })?;
        } else if is_replace {
            if !already_staged && !path.is_file() {
                return Err(edit_operation_error(
                    operation,
                    operation_name,
                    &rel,
                    ServiceError::validation(format!("Replace file must exist: {display}")),
                ));
            }
            let search = search.unwrap();
            let count = entry.4.match_indices(&search).count();
            if search.is_empty() {
                return Err(edit_operation_error(
                    operation,
                    operation_name,
                    &rel,
                    ServiceError::validation(format!("search matched 0 times in {display}")),
                ));
            }
            if count != 1 {
                return Err(edit_operation_error(
                    operation,
                    operation_name,
                    &rel,
                    ServiceError::validation(format!("search matched {count} times in {display}")),
                ));
            }
            entry.4 = entry.4.replacen(&search, &replace.unwrap(), 1);
        } else {
            let content = content.unwrap();
            entry.1 = if path.exists() {
                PatchOp::Modify
            } else {
                PatchOp::Create
            };
            entry.4 = content;
        }
        if !text_is_allowed(&entry.4) {
            return Err(edit_operation_error(
                operation,
                operation_name,
                &rel,
                ServiceError::validation("binary or too large"),
            ));
        }
    }
    let total_after: usize = text_by_path.values().map(|entry| entry.4.len()).sum();
    if total_after > MAX_PATCH_AFTER_BYTES {
        return Err(ServiceError::validation("Patch after text exceeds 1 MB"));
    }
    let mut call_files = Vec::with_capacity(text_by_path.len());
    for (display, (_, op, base, before, after)) in text_by_path {
        call_files.push(PatchFile {
            path: display,
            op,
            base_sha256: base,
            before,
            after,
        });
    }

    let prior_files = patch.files.clone();
    let first_propose = prior_files.is_empty();
    let mut merged_files = prior_files;
    for call_file in &call_files {
        let (target, _) = resolve_in_project(&project.root, &call_file.path)?;
        let key = patch_path_key(&target);
        if let Some(existing) = merged_files.iter_mut().find(|file| {
            resolve_in_project(&project.root, &file.path)
                .ok()
                .is_some_and(|(path, _)| patch_path_key(&path) == key)
        }) {
            existing.after = call_file.after.clone();
        } else {
            merged_files.push(call_file.clone());
        }
    }
    if merged_files.len() > MAX_PATCH_TOTAL_FILES {
        return Err(ServiceError::validation(
            "Patch must contain at most 80 distinct files",
        ));
    }
    let total_patch_after: usize = merged_files.iter().map(|file| file.after.len()).sum();
    if total_patch_after > MAX_PATCH_TOTAL_AFTER_BYTES {
        return Err(ServiceError::validation("Patch after text exceeds 4 MB"));
    }
    patch.files = merged_files;
    patch.proposed_edit_count = total_edits;
    if first_propose {
        patch.title = title.to_owned();
        patch.summary = summary;
    }
    super::validate_record_text(None, Some(&patch))?;
    reject_pending_overlap(project, &patch)?;
    let written =
        write_patch_files_incremental(project, run_id, &patch, &call_files, previous_journal)?;
    if let Some(step) = patch
        .steps
        .iter_mut()
        .rfind(|step| step.finished_at.is_none())
    {
        for file in &call_files {
            let net_file = patch
                .files
                .iter()
                .find(|candidate| candidate.path == file.path)
                .unwrap_or(file);
            if !step.files.iter().any(|entry| entry.path == net_file.path) {
                step.files.push(PatchStepFile {
                    path: net_file.path.clone(),
                    op: net_file.op,
                });
            }
        }
    }
    patch.rev += 1;
    if let Err(error) = atomic_json(&path, &patch) {
        return Err(io_error_after_writes(
            format!(
                "Workspace files were written but patch could not be saved: {}",
                error.message
            ),
            &written.written_files,
            &written.created_directories,
        ));
    }
    sink.emit(ChangeEvent::PatchUpdated(patch_summary_for_path(
        &patch, &path,
    )?));
    Ok(patch)
}

pub fn patch_list(
    project: &ProjectServices,
    run_id: &str,
) -> Result<Vec<PatchSummary>, ServiceError> {
    validate_patch_id(run_id)?;
    let directory = patch_directory(project, run_id);
    let entries = match fs::read_dir(&directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(ServiceError::new(ServiceErrorCode::Io, error.to_string())),
    };
    let mut records = Vec::new();
    let mut journaled = std::collections::HashSet::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if let Some(id) = patch_journal_id(&path) {
            journaled.insert(id.to_owned());
            continue;
        }
        if !numeric_patch_record(&path) {
            continue;
        }
        let file_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("<invalid>");
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(_) => {
                tauri_plugin_log::log::warn!(
                    "Skipping unreadable patch record for run {run_id}, file {file_name}"
                );
                continue;
            }
        };
        match serde_json::from_slice::<PatchListRecord>(&bytes) {
            Ok(record) => records.push(record),
            Err(_) => tauri_plugin_log::log::warn!(
                "Skipping malformed patch record for run {run_id}, file {file_name}"
            ),
        }
    }
    let mut patches = records
        .into_iter()
        .map(|record| {
            let has_journal = journaled.contains(&record.id);
            record.summary(has_journal)
        })
        .collect::<Vec<_>>();
    patches.sort_by(|left, right| {
        right
            .created_at
            .cmp(&left.created_at)
            .then_with(|| right.id.cmp(&left.id))
    });
    Ok(patches)
}

pub fn patch_records(
    project: &ProjectServices,
    run_id: &str,
) -> Result<Vec<(usize, Patch)>, ServiceError> {
    let directory = patch_directory(project, run_id);
    let entries = match fs::read_dir(&directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(ServiceError::new(ServiceErrorCode::Io, error.to_string())),
    };
    let mut patches = Vec::new();
    for entry in entries {
        let entry =
            entry.map_err(|error| ServiceError::new(ServiceErrorCode::Io, error.to_string()))?;
        if !numeric_patch_record(&entry.path()) {
            continue;
        }
        let index = entry
            .path()
            .file_stem()
            .and_then(|stem| stem.to_str())
            .and_then(|stem| stem.parse::<usize>().ok())
            .ok_or_else(|| ServiceError::new(ServiceErrorCode::Corrupt, "Invalid patch index"))?;
        let bytes = fs::read(entry.path())
            .map_err(|error| ServiceError::new(ServiceErrorCode::Io, error.to_string()))?;
        let patch: Patch = serde_json::from_slice(&bytes)
            .map_err(|error| ServiceError::new(ServiceErrorCode::Corrupt, error.to_string()))?;
        if patch.run_id != run_id {
            return Err(ServiceError::new(
                ServiceErrorCode::Corrupt,
                "Patch record does not belong to its run",
            ));
        }
        patches.push((index, patch));
    }
    patches.sort_by_key(|(index, _)| *index);
    Ok(patches)
}

pub fn patch_get(
    project: &ProjectServices,
    run_id: &str,
    patch_id: &str,
) -> Result<Patch, ServiceError> {
    validate_patch_id(run_id)?;
    validate_patch_id(patch_id)?;
    for entry in fs::read_dir(patch_directory(project, run_id))
        .map_err(|error| ServiceError::new(ServiceErrorCode::Io, error.to_string()))?
    {
        let entry =
            entry.map_err(|error| ServiceError::new(ServiceErrorCode::Io, error.to_string()))?;
        if let Ok(bytes) = fs::read(entry.path()) {
            if let Ok(patch) = serde_json::from_slice::<Patch>(&bytes) {
                if patch.id == patch_id {
                    return Ok(patch);
                }
            }
        }
    }
    Err(ServiceError::new(
        ServiceErrorCode::NotFound,
        "Patch not found",
    ))
}

fn patch_path(
    project: &ProjectServices,
    run_id: &str,
    patch_id: &str,
) -> Result<(Patch, PathBuf), ServiceError> {
    let patch = patch_get(project, run_id, patch_id)?;
    let directory = patch_directory(project, run_id);
    let mut found = None;
    for entry in fs::read_dir(&directory)
        .map_err(|error| ServiceError::new(ServiceErrorCode::Io, error.to_string()))?
    {
        let entry =
            entry.map_err(|error| ServiceError::new(ServiceErrorCode::Io, error.to_string()))?;
        if let Ok(bytes) = fs::read(entry.path()) {
            if serde_json::from_slice::<Patch>(&bytes)
                .ok()
                .as_ref()
                .is_some_and(|item| item.id == patch_id)
            {
                found = Some(entry.path());
                break;
            }
        }
    }
    Ok((
        patch,
        found.ok_or_else(|| ServiceError::new(ServiceErrorCode::NotFound, "Patch not found"))?,
    ))
}

fn patch_thinking_path(patch_path: &Path) -> Result<PathBuf, ServiceError> {
    let index = patch_path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .ok_or_else(|| ServiceError::new(ServiceErrorCode::Corrupt, "Invalid patch index"))?;
    Ok(patch_path.with_file_name(format!("{index}.thinking.jsonl")))
}

pub fn patch_view(
    project: &ProjectServices,
    run_id: &str,
    patch_id: &str,
) -> Result<PatchView, ServiceError> {
    let patch = patch_get(project, run_id, patch_id)?;
    let journaled = patch_has_journal(project, run_id, patch_id)?;
    Ok(PatchView::from_patch(patch, journaled))
}

pub fn read_patch_thinking(
    project: &ProjectServices,
    run_id: &str,
    patch_id: &str,
    offset: u64,
) -> Result<PatchThinkingChunk, ServiceError> {
    let (_, record_path) = patch_path(project, run_id, patch_id)?;
    let path = patch_thinking_path(&record_path)?;
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(PatchThinkingChunk {
                entries: Vec::new(),
                next_offset: 0,
                reset: offset > 0,
            });
        }
        Err(error) => return Err(ServiceError::new(ServiceErrorCode::Io, error.to_string())),
    };
    let reset = offset > bytes.len() as u64;
    let start = if reset { 0 } else { offset as usize };
    let mut cursor = start;
    let mut entries = Vec::new();
    const PAGE_BYTES: usize = 262_144;
    while cursor < bytes.len() {
        let Some(relative_newline) = bytes[cursor..].iter().position(|byte| *byte == b'\n') else {
            break;
        };
        let end = cursor + relative_newline + 1;
        if end - start > PAGE_BYTES && cursor > start {
            break;
        }
        if let Ok(entry) = serde_json::from_slice::<PatchThinkingEntry>(&bytes[cursor..end - 1]) {
            entries.push(entry);
        }
        cursor = end;
        if cursor - start >= PAGE_BYTES {
            break;
        }
    }
    Ok(PatchThinkingChunk {
        entries,
        next_offset: cursor as u64,
        reset,
    })
}

pub fn patch_discard(
    project: &ProjectServices,
    run_id: &str,
    patch_id: &str,
    force: bool,
    sink: &dyn EventSink,
) -> Result<PatchSummary, ServiceError> {
    patch_discard_with_writer(
        project,
        run_id,
        patch_id,
        force,
        sink,
        &write_workspace_target,
    )
}

fn patch_discard_with_writer(
    project: &ProjectServices,
    run_id: &str,
    patch_id: &str,
    force: bool,
    sink: &dyn EventSink,
    write_workspace: &dyn Fn(&Path, &[u8]) -> io::Result<()>,
) -> Result<PatchSummary, ServiceError> {
    let (mut patch, path) = patch_path(project, run_id, patch_id)?;
    super::validate_record_text(None, Some(&patch))?;
    if !matches!(patch.status, PatchStatus::Pending | PatchStatus::Failed) {
        return Err(ServiceError::new(
            ServiceErrorCode::InvalidTransition,
            "Only pending or journaled failed patches can be discarded",
        ));
    }
    let journal_path = patch_journal_path(project, run_id, patch_id);
    let journal = match fs::symlink_metadata(&journal_path) {
        Ok(_) => Some(read_patch_journal(project, run_id, &patch)?),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => {
            return Err(ServiceError::new(
                ServiceErrorCode::Corrupt,
                format!("Patch write journal is unreadable: {error}"),
            ))
        }
    };
    if patch.status == PatchStatus::Failed && journal.is_none() {
        return Err(ServiceError::new(
            ServiceErrorCode::InvalidTransition,
            "A failed patch without a journal cannot be discarded",
        ));
    }

    if let Some(journal) = &journal {
        revert_patch_files(project, run_id, journal, force, write_workspace)?;
    }

    patch.status = PatchStatus::Discarded;
    patch.rev += 1;
    atomic_json(&path, &patch)?;
    let summary = patch.summary(false);
    sink.emit(ChangeEvent::PatchUpdated(summary.clone()));

    if let Some(journal) = &journal {
        for edited in &journal.edited_files {
            fs::remove_file(patch_snapshot_path(project, run_id, &edited.snapshot))
                .map_err(|error| ServiceError::new(ServiceErrorCode::Io, error.to_string()))?;
        }
        fs::remove_file(journal_path)
            .map_err(|error| ServiceError::new(ServiceErrorCode::Io, error.to_string()))?;
    }
    Ok(summary)
}

fn atomic_write_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let temp = path
        .parent()
        .unwrap_or(Path::new("."))
        .join(format!(".praide-write-{}.tmp", uuid::Uuid::new_v4()));
    let result = (|| {
        let mut file = fs::File::create(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        replace_file(&temp, path)
    })();
    if let Err(error) = result {
        let _ = fs::remove_file(&temp);
        Err(error)
    } else {
        Ok(())
    }
}

fn write_workspace_target(path: &Path, bytes: &[u8]) -> io::Result<()> {
    fs::write(path, bytes)
}

#[cfg(not(windows))]
fn replace_file(source: &Path, destination: &Path) -> io::Result<()> {
    fs::rename(source, destination)
}

#[cfg(windows)]
fn replace_file(source: &Path, destination: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
    };

    let source = source
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect::<Vec<_>>();
    let destination = destination
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect::<Vec<_>>();
    let result = unsafe {
        MoveFileExW(
            source.as_ptr(),
            destination.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn patch_journal_path(project: &ProjectServices, run_id: &str, patch_id: &str) -> PathBuf {
    patch_directory(project, run_id).join(format!("{patch_id}.journal.json"))
}

pub(crate) fn journaled_patch_ids(run_directory: &Path) -> Result<Vec<String>, ServiceError> {
    let patches_directory = run_directory.join("patches");
    let entries = match fs::read_dir(&patches_directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(ServiceError::new(ServiceErrorCode::Io, error.to_string())),
    };
    let mut journaled = Vec::new();
    for entry in entries {
        let entry =
            entry.map_err(|error| ServiceError::new(ServiceErrorCode::Io, error.to_string()))?;
        if !numeric_patch_record(&entry.path()) {
            continue;
        }
        let bytes = fs::read(entry.path())
            .map_err(|error| ServiceError::new(ServiceErrorCode::Corrupt, error.to_string()))?;
        let patch: Patch = serde_json::from_slice(&bytes).map_err(|error| {
            ServiceError::new(
                ServiceErrorCode::Corrupt,
                format!("Could not inspect patch record before deleting run: {error}"),
            )
        })?;
        validate_patch_id(&patch.id).map_err(|error| {
            ServiceError::new(
                ServiceErrorCode::Corrupt,
                format!("Patch record has an invalid id: {}", error.message),
            )
        })?;
        let journal_path = patches_directory.join(format!("{}.journal.json", patch.id));
        match fs::symlink_metadata(&journal_path) {
            Ok(_) => journaled.push(patch.id),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(ServiceError::new(ServiceErrorCode::Io, error.to_string())),
        }
    }
    journaled.sort();
    Ok(journaled)
}

pub fn patch_has_journal(
    project: &ProjectServices,
    run_id: &str,
    patch_id: &str,
) -> Result<bool, ServiceError> {
    match fs::symlink_metadata(patch_journal_path(project, run_id, patch_id)) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(ServiceError::new(ServiceErrorCode::Io, error.to_string())),
    }
}

pub(crate) fn recover_running_patches(root: &Path, sink: &dyn EventSink) {
    let runs_directory = root.join(".praide").join("runs");
    let entries = match fs::read_dir(&runs_directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return,
        Err(error) => {
            tauri_plugin_log::log::error!(
                "Could not scan interrupted patches in {}: {error}",
                runs_directory.display()
            );
            return;
        }
    };
    for entry in entries {
        let run_directory = match entry {
            Ok(entry) if matches!(entry.file_type(), Ok(file_type) if file_type.is_dir()) => {
                entry.path()
            }
            Ok(_) => continue,
            Err(error) => {
                tauri_plugin_log::log::error!(
                    "Could not inspect run directory while recovering patches: {error}"
                );
                continue;
            }
        };
        let patches_directory = run_directory.join("patches");
        let patches = match fs::read_dir(&patches_directory) {
            Ok(patches) => patches,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => {
                tauri_plugin_log::log::error!(
                    "Could not scan patches in {}: {error}",
                    patches_directory.display()
                );
                continue;
            }
        };
        for entry in patches {
            let entry = match entry {
                Ok(entry) if numeric_patch_record(&entry.path()) => entry,
                Ok(_) => continue,
                Err(error) => {
                    tauri_plugin_log::log::error!(
                        "Could not inspect patch in {}: {error}",
                        patches_directory.display()
                    );
                    continue;
                }
            };
            let bytes = match fs::read(entry.path()) {
                Ok(bytes) => bytes,
                Err(error) => {
                    tauri_plugin_log::log::error!(
                        "Could not read patch record {}: {error}",
                        entry.path().display()
                    );
                    continue;
                }
            };
            let mut patch: Patch = match serde_json::from_slice(&bytes) {
                Ok(patch) => patch,
                Err(error) => {
                    tauri_plugin_log::log::error!(
                        "Skipping malformed patch record {}: {error}",
                        entry.path().display()
                    );
                    continue;
                }
            };
            if patch.status != PatchStatus::Running {
                continue;
            }
            patch.status = PatchStatus::Failed;
            patch.result = Some(PatchResult {
                outcome: PatchResultOutcome::Failed,
                summary: None,
                reason: Some("interrupted (app closed during run)".into()),
            });
            patch.finished_at = Some(now_ms());
            for step in &mut patch.steps {
                if step.finished_at.is_none() {
                    step.finished_at = Some(now_ms());
                    step.result = Some(PatchStepResult {
                        outcome: crate::services::service_error::RunOutcome::Failed,
                        summary: None,
                        reason: Some("interrupted".into()),
                    });
                }
            }
            patch.rev += 1;
            if let Err(error) = atomic_json(&entry.path(), &patch) {
                tauri_plugin_log::log::error!(
                    "Could not recover interrupted patch {}: {error}",
                    entry.path().display()
                );
                continue;
            }
            match patch_summary_for_path(&patch, &entry.path()) {
                Ok(summary) => sink.emit(ChangeEvent::PatchUpdated(summary)),
                Err(error) => tauri_plugin_log::log::error!(
                    "Could not inspect journal for recovered patch {}: {}",
                    patch.id,
                    error.message
                ),
            }
        }
    }
}

fn patch_snapshot_path(project: &ProjectServices, run_id: &str, snapshot: &str) -> PathBuf {
    patch_directory(project, run_id).join(snapshot)
}

fn resolve_patch_target(
    project: &ProjectServices,
    relative: &str,
) -> Result<(PathBuf, String), ServiceError> {
    let (_, display) = resolve_in_project(&project.root, relative)?;
    let root = project
        .root
        .canonicalize()
        .map_err(|error| ServiceError::new(ServiceErrorCode::Io, error.to_string()))?;
    Ok((root.join(&display), display))
}

fn resolve_patch_target_following(
    project: &ProjectServices,
    relative: &str,
) -> Result<(PathBuf, String), ServiceError> {
    resolve_in_project(&project.root, relative)
}

fn read_patch_journal(
    project: &ProjectServices,
    run_id: &str,
    patch: &Patch,
) -> Result<PatchJournal, ServiceError> {
    let path = patch_journal_path(project, run_id, &patch.id);
    let bytes = fs::read(&path).map_err(|error| {
        ServiceError::new(
            ServiceErrorCode::Corrupt,
            format!("Patch write journal is missing or unreadable: {error}"),
        )
    })?;
    let journal: PatchJournal = serde_json::from_slice(&bytes).map_err(|error| {
        ServiceError::new(
            ServiceErrorCode::Corrupt,
            format!("Patch write journal is invalid: {error}"),
        )
    })?;
    if journal.schema_version != PATCH_JOURNAL_SCHEMA_VERSION {
        return Err(ServiceError::new(
            ServiceErrorCode::Corrupt,
            format!(
                "Unsupported patch journal schema version: {}",
                journal.schema_version
            ),
        ));
    }
    let snapshot_prefix = format!("{}.snapshot-", patch.id);
    if journal.patch_id != patch.id
        || journal.edited_files.iter().any(|edited| {
            !edited.snapshot.starts_with(&snapshot_prefix)
                || !edited.snapshot.ends_with(".bin")
                || edited.snapshot.contains('/')
                || edited.snapshot.contains('\\')
        })
    {
        return Err(ServiceError::new(
            ServiceErrorCode::Corrupt,
            "Patch journal does not match the patch",
        ));
    }

    let mut expected = std::collections::HashMap::new();
    for file in &patch.files {
        let (target, _) = resolve_in_project(&project.root, &file.path).map_err(|error| {
            ServiceError::new(
                ServiceErrorCode::Corrupt,
                format!("Patch path in journal is invalid: {}", error.message),
            )
        })?;
        if expected
            .insert(patch_path_key(&target), (file, target))
            .is_some()
        {
            return Err(ServiceError::new(
                ServiceErrorCode::Corrupt,
                "Patch contains duplicate file paths",
            ));
        }
    }

    let allow_ahead_of_record = patch.status == PatchStatus::Failed;
    let mut written_paths = std::collections::HashSet::new();
    for written in &journal.written_files {
        let (target, _) = resolve_in_project(&project.root, &written.path).map_err(|error| {
            ServiceError::new(
                ServiceErrorCode::Corrupt,
                format!("Journal path is invalid: {}", error.message),
            )
        })?;
        let key = patch_path_key(&target);
        let Some((file, _)) = expected.get(&key) else {
            if allow_ahead_of_record && is_sha256(&written.sha256) && written_paths.insert(key) {
                continue;
            }
            return Err(ServiceError::new(
                ServiceErrorCode::Corrupt,
                "Journal contains a file not present in the patch",
            ));
        };
        if (!allow_ahead_of_record && written.sha256 != sha256(file.after.as_bytes()))
            || !is_sha256(&written.sha256)
            || !written_paths.insert(key)
        {
            return Err(ServiceError::new(
                ServiceErrorCode::Corrupt,
                "Journal written-file hashes do not match the patch",
            ));
        }
    }
    if expected.keys().any(|key| !written_paths.contains(key)) {
        return Err(ServiceError::new(
            ServiceErrorCode::Corrupt,
            "Journal does not record every patch file",
        ));
    }

    let mut classified_paths = std::collections::HashSet::new();
    for path in &journal.created_files {
        let (target, _) = resolve_in_project(&project.root, path).map_err(|error| {
            ServiceError::new(
                ServiceErrorCode::Corrupt,
                format!("Journal path is invalid: {}", error.message),
            )
        })?;
        let key = patch_path_key(&target);
        let matching_create = expected
            .get(&key)
            .is_some_and(|(file, _)| file.op == PatchOp::Create);
        if (!matching_create && !allow_ahead_of_record) || !classified_paths.insert(key) {
            return Err(ServiceError::new(
                ServiceErrorCode::Corrupt,
                "Journal created-file list does not match the patch",
            ));
        }
    }
    for path in &journal.overwritten_empty_files {
        let (target, _) = resolve_in_project(&project.root, path).map_err(|error| {
            ServiceError::new(
                ServiceErrorCode::Corrupt,
                format!("Journal path is invalid: {}", error.message),
            )
        })?;
        let key = patch_path_key(&target);
        let matching_create = expected
            .get(&key)
            .is_some_and(|(file, _)| file.op == PatchOp::Create);
        if (!matching_create && !allow_ahead_of_record) || !classified_paths.insert(key) {
            return Err(ServiceError::new(
                ServiceErrorCode::Corrupt,
                "Journal overwritten-empty-file list does not match the patch",
            ));
        }
    }
    for edited in &journal.edited_files {
        let (target, _) = resolve_in_project(&project.root, &edited.path).map_err(|error| {
            ServiceError::new(
                ServiceErrorCode::Corrupt,
                format!("Journal path is invalid: {}", error.message),
            )
        })?;
        let key = patch_path_key(&target);
        let matching_modify = expected.get(&key).is_some_and(|(file, _)| {
            file.op == PatchOp::Modify
                && file.base_sha256.as_deref() == Some(edited.original_sha256.as_str())
        });
        if (!matching_modify && !allow_ahead_of_record) || !classified_paths.insert(key) {
            return Err(ServiceError::new(
                ServiceErrorCode::Corrupt,
                "Journal edited-file list does not match the patch",
            ));
        }
    }
    if expected.keys().any(|key| !classified_paths.contains(key)) {
        return Err(ServiceError::new(
            ServiceErrorCode::Corrupt,
            "Journal does not classify every patch file",
        ));
    }

    let mut directory_paths = std::collections::HashSet::new();
    for directory in &journal.created_directories {
        let (target, _) = resolve_in_project(&project.root, directory).map_err(|error| {
            ServiceError::new(
                ServiceErrorCode::Corrupt,
                format!("Journal directory is invalid: {}", error.message),
            )
        })?;
        if !directory_paths.insert(patch_path_key(&target))
            || !journal.created_files.iter().any(|file| {
                resolve_in_project(&project.root, file)
                    .ok()
                    .is_some_and(|(file_path, _)| file_path.starts_with(&target))
            })
        {
            return Err(ServiceError::new(
                ServiceErrorCode::Corrupt,
                "Journal created-directory list does not match created files",
            ));
        }
    }

    for edited in &journal.edited_files {
        let snapshot = patch_snapshot_path(project, run_id, &edited.snapshot);
        let bytes = fs::read(snapshot).map_err(|error| {
            ServiceError::new(
                ServiceErrorCode::Corrupt,
                format!("Patch snapshot is missing or unreadable: {error}"),
            )
        })?;
        if sha256(&bytes) != edited.original_sha256 {
            return Err(ServiceError::new(
                ServiceErrorCode::Corrupt,
                "Patch snapshot hash does not match its journal",
            ));
        }
    }
    Ok(journal)
}

fn is_sha256(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn journal_matches_patch(patch: &Patch, journal: &PatchJournal) -> bool {
    journal.written_files.len() == patch.files.len()
        && patch.files.iter().all(|file| {
            journal.written_files.iter().any(|written| {
                written.path == file.path && written.sha256 == sha256(file.after.as_bytes())
            })
        })
}

fn preflight_patch_revert(
    project: &ProjectServices,
    journal: &PatchJournal,
    force: bool,
) -> Result<(), ServiceError> {
    let created = journal
        .created_files
        .iter()
        .map(|path| resolve_patch_target(project, path).map(|(target, _)| patch_path_key(&target)))
        .collect::<Result<std::collections::HashSet<_>, _>>()?;
    let mut original_hashes = std::collections::HashMap::new();
    for edited in &journal.edited_files {
        let (target, _) = resolve_patch_target_following(project, &edited.path)?;
        original_hashes.insert(patch_path_key(&target), edited.original_sha256.clone());
    }
    for overwritten in &journal.overwritten_empty_files {
        let (target, _) = resolve_patch_target_following(project, overwritten)?;
        original_hashes.insert(patch_path_key(&target), sha256(b""));
    }

    let mut conflicts = Vec::new();
    for written in &journal.written_files {
        let (lexical_target, display) = resolve_patch_target(project, &written.path)?;
        let target = if created.contains(&patch_path_key(&lexical_target)) {
            lexical_target
        } else {
            resolve_patch_target_following(project, &written.path)?.0
        };
        let key = patch_path_key(&target);
        match fs::read(&target) {
            Ok(bytes) => {
                let current_hash = sha256(&bytes);
                if current_hash == written.sha256
                    || original_hashes
                        .get(&key)
                        .is_some_and(|hash| hash == &current_hash)
                    || force
                {
                    continue;
                }
                conflicts.push(display);
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound && created.contains(&key) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound && force => {}
            Err(_) if force => {}
            Err(_) => conflicts.push(display),
        }
    }
    if conflicts.is_empty() || force {
        Ok(())
    } else {
        Err(ServiceError::new(
            ServiceErrorCode::PatchConflict,
            format!(
                "Patch files changed since they were written: {}",
                conflicts.join(", ")
            ),
        ))
    }
}

fn revert_io_error(message: &str, reverted: &[String]) -> ServiceError {
    ServiceError::new(
        ServiceErrorCode::Io,
        format!("{message}; already reverted: [{}]", reverted.join(", ")),
    )
}

fn revert_patch_files(
    project: &ProjectServices,
    run_id: &str,
    journal: &PatchJournal,
    force: bool,
    write_workspace: &dyn Fn(&Path, &[u8]) -> io::Result<()>,
) -> Result<(), ServiceError> {
    preflight_patch_revert(project, journal, force)?;
    let mut reverted = Vec::new();

    for edited in &journal.edited_files {
        let (target, display) = resolve_patch_target_following(project, &edited.path)
            .map_err(|error| revert_io_error(&error.message, &reverted))?;
        if fs::read(&target)
            .ok()
            .is_some_and(|bytes| sha256(&bytes) == edited.original_sha256)
        {
            continue;
        }
        let snapshot = patch_snapshot_path(project, run_id, &edited.snapshot);
        let bytes = fs::read(&snapshot).map_err(|error| {
            revert_io_error(
                &format!("Could not read snapshot for {display}: {error}"),
                &reverted,
            )
        })?;
        if sha256(&bytes) != edited.original_sha256 {
            return Err(revert_io_error(
                &format!("Snapshot hash changed for {display}"),
                &reverted,
            ));
        }
        write_workspace(&target, &bytes).map_err(|error| {
            revert_io_error(&format!("Could not restore {display}: {error}"), &reverted)
        })?;
        reverted.push(display);
    }

    for overwritten in &journal.overwritten_empty_files {
        let (target, display) = resolve_patch_target_following(project, overwritten)
            .map_err(|error| revert_io_error(&error.message, &reverted))?;
        if fs::read(&target).is_ok_and(|bytes| bytes.is_empty()) {
            continue;
        }
        write_workspace(&target, b"").map_err(|error| {
            revert_io_error(
                &format!("Could not restore empty file {display}: {error}"),
                &reverted,
            )
        })?;
        reverted.push(display);
    }

    for created in &journal.created_files {
        let (target, display) = resolve_patch_target(project, created)
            .map_err(|error| revert_io_error(&error.message, &reverted))?;
        match fs::symlink_metadata(&target) {
            Ok(_) => fs::remove_file(&target).map_err(|error| {
                revert_io_error(
                    &format!("Could not remove created file {display}: {error}"),
                    &reverted,
                )
            })?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(revert_io_error(
                    &format!("Could not inspect created file {display}: {error}"),
                    &reverted,
                ))
            }
        }
        reverted.push(display);
    }

    for directory in journal.created_directories.iter().rev() {
        let (target, display) = resolve_patch_target(project, directory)
            .map_err(|error| revert_io_error(&error.message, &reverted))?;
        let metadata = match fs::symlink_metadata(&target) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(revert_io_error(
                    &format!("Could not inspect created directory {display}: {error}"),
                    &reverted,
                ))
            }
        };
        if metadata.file_type().is_symlink() || !metadata.is_dir() {
            tauri_plugin_log::log::warn!(
                "Leaving patch-created path {display} in place because it is no longer a directory"
            );
            continue;
        }
        match fs::read_dir(&target) {
            Ok(mut entries) => {
                if entries.next().is_some() {
                    tauri_plugin_log::log::warn!(
                        "Leaving non-empty patch-created directory {display} in place"
                    );
                    continue;
                }
            }
            Err(error) => {
                return Err(revert_io_error(
                    &format!("Could not inspect created directory {display}: {error}"),
                    &reverted,
                ))
            }
        }
        match fs::remove_dir(&target) {
            Ok(()) => reverted.push(display),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) if error.kind() == io::ErrorKind::DirectoryNotEmpty => {
                tauri_plugin_log::log::warn!(
                    "Leaving non-empty patch-created directory {display} in place"
                );
            }
            Err(error) => {
                return Err(revert_io_error(
                    &format!("Could not remove created directory {display}: {error}"),
                    &reverted,
                ))
            }
        }
    }
    Ok(())
}

#[derive(Debug)]
struct PlannedPatchFile {
    operation: usize,
    target: PathBuf,
    display: String,
    op: PatchOp,
    bytes: Vec<u8>,
    original: Option<Vec<u8>>,
    overwrites_empty: bool,
}

fn operation_error(operation: usize, file: &PatchFile, error: ServiceError) -> ServiceError {
    ServiceError::new(
        error.code,
        format!(
            "Patch operation {operation} ({:?} {}): {}",
            file.op, file.path, error.message
        ),
    )
}

fn edit_operation_error(
    operation: usize,
    operation_name: &str,
    path: &str,
    error: ServiceError,
) -> ServiceError {
    ServiceError::new(
        error.code,
        format!(
            "Patch operation {operation} ({operation_name} {path}): {}",
            error.message
        ),
    )
}

fn plan_missing_directories(
    root: &Path,
    target: &Path,
    directories: &mut Vec<PathBuf>,
    seen: &mut std::collections::HashSet<PathBuf>,
) -> Result<(), ServiceError> {
    let mut current = target
        .parent()
        .ok_or_else(|| ServiceError::validation("Patch target has no parent directory"))?;
    let mut missing = Vec::new();
    while current != root {
        if !current.starts_with(root) {
            return Err(validation_path(&target.to_string_lossy()));
        }
        match fs::metadata(current) {
            Ok(metadata) if metadata.is_dir() => break,
            Ok(_) => {
                return Err(ServiceError::new(
                    ServiceErrorCode::PatchConflict,
                    format!("Parent is not a directory: {}", current.display()),
                ))
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                missing.push(current.to_path_buf());
            }
            Err(error) => return Err(ServiceError::new(ServiceErrorCode::Io, error.to_string())),
        }
        current = current
            .parent()
            .ok_or_else(|| ServiceError::validation("Patch target is outside the project"))?;
    }
    for directory in missing.into_iter().rev() {
        if seen.insert(directory.clone()) {
            directories.push(directory);
        }
    }
    Ok(())
}

fn preflight_patch(
    project: &ProjectServices,
    patch: &Patch,
) -> Result<(Vec<PlannedPatchFile>, Vec<PathBuf>), ServiceError> {
    let root = project
        .root
        .canonicalize()
        .map_err(|error| ServiceError::new(ServiceErrorCode::Io, error.to_string()))?;
    let root = PathBuf::from(strip_windows_verbatim_prefix(&root.to_string_lossy()));
    let mut planned = Vec::with_capacity(patch.files.len());
    let mut directories = Vec::new();
    let mut seen_directories = std::collections::HashSet::new();

    for (index, file) in patch.files.iter().enumerate() {
        let operation = index + 1;
        let (target, display) = resolve_in_project(&root, &file.path)
            .map_err(|error| operation_error(operation, file, error))?;
        let mut original = None;
        let mut overwrites_empty = false;
        match file.op {
            PatchOp::Create => match fs::symlink_metadata(&target) {
                Ok(metadata) if metadata.is_file() && metadata.len() == 0 => {
                    overwrites_empty = true;
                }
                Ok(_) => {
                    return Err(operation_error(
                        operation,
                        file,
                        ServiceError::new(ServiceErrorCode::PatchConflict, "target not empty"),
                    ))
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => {
                    return Err(operation_error(
                        operation,
                        file,
                        ServiceError::new(ServiceErrorCode::Io, error.to_string()),
                    ))
                }
            },
            PatchOp::Modify => {
                let bytes = match fs::read(&target) {
                    Ok(bytes) => bytes,
                    Err(_) => {
                        return Err(operation_error(
                            operation,
                            file,
                            ServiceError::new(
                                ServiceErrorCode::PatchConflict,
                                "base file is missing or unreadable",
                            ),
                        ))
                    }
                };
                if file.base_sha256.as_deref() != Some(sha256(&bytes).as_str()) {
                    return Err(operation_error(
                        operation,
                        file,
                        ServiceError::new(ServiceErrorCode::PatchConflict, "base hash mismatch"),
                    ));
                }
                original = Some(bytes);
            }
        }
        if file.op == PatchOp::Create {
            plan_missing_directories(&root, &target, &mut directories, &mut seen_directories)
                .map_err(|error| operation_error(operation, file, error))?;
        }
        planned.push(PlannedPatchFile {
            operation,
            target,
            display,
            op: file.op,
            bytes: file.after.as_bytes().to_vec(),
            original,
            overwrites_empty,
        });
    }
    Ok((planned, directories))
}

fn path_relative_to(root: &Path, path: &Path) -> Result<String, ServiceError> {
    path.strip_prefix(root)
        .map(|relative| relative.to_string_lossy().replace('\\', "/"))
        .map_err(|_| validation_path(&path.to_string_lossy()))
}

fn io_error_after_writes(
    message: impl AsRef<str>,
    written: &[String],
    directories: &[String],
) -> ServiceError {
    ServiceError::new(
        ServiceErrorCode::Io,
        format!(
            "{}; already written files: [{}]; created directories: [{}]",
            message.as_ref(),
            written.join(", "),
            directories.join(", ")
        ),
    )
}

#[derive(Debug)]
struct PatchWriteReport {
    created_directories: Vec<String>,
    written_files: Vec<String>,
}

#[cfg(test)]
fn write_patch_files(
    project: &ProjectServices,
    run_id: &str,
    patch: &Patch,
) -> Result<PatchWriteReport, ServiceError> {
    write_patch_files_incremental(project, run_id, patch, &patch.files, None)
}

fn write_patch_files_incremental(
    project: &ProjectServices,
    run_id: &str,
    patch: &Patch,
    call_files: &[PatchFile],
    previous_journal: Option<PatchJournal>,
) -> Result<PatchWriteReport, ServiceError> {
    let mut call_patch = patch.clone();
    call_patch.files = call_files.to_vec();
    let (planned, directories) = preflight_patch(project, &call_patch)?;
    let root = project
        .root
        .canonicalize()
        .map_err(|error| ServiceError::new(ServiceErrorCode::Io, error.to_string()))?;
    let root = PathBuf::from(strip_windows_verbatim_prefix(&root.to_string_lossy()));
    let directory_paths = directories
        .iter()
        .map(|directory| path_relative_to(&root, directory))
        .collect::<Result<Vec<_>, _>>()?;
    let mut journal = previous_journal.unwrap_or_else(|| PatchJournal {
        schema_version: PATCH_JOURNAL_SCHEMA_VERSION,
        patch_id: patch.id.clone(),
        created_directories: Vec::new(),
        created_files: Vec::new(),
        overwritten_empty_files: Vec::new(),
        edited_files: Vec::new(),
        written_files: Vec::new(),
    });
    if journal.patch_id != patch.id {
        return Err(ServiceError::new(
            ServiceErrorCode::Corrupt,
            "Patch write journal does not match the patch",
        ));
    }
    let previous_paths = journal
        .written_files
        .iter()
        .map(|file| {
            resolve_in_project(&project.root, &file.path).map(|(target, _)| patch_path_key(&target))
        })
        .collect::<Result<std::collections::HashSet<_>, _>>()?;
    let mut snapshots = Vec::new();
    let mut new_directory_keys = journal
        .created_directories
        .iter()
        .filter_map(|directory| {
            resolve_in_project(&project.root, directory)
                .ok()
                .map(|(path, _)| patch_path_key(&path))
        })
        .collect::<std::collections::HashSet<_>>();
    for (index, item) in planned.iter().enumerate() {
        let key = patch_path_key(&item.target);
        if previous_paths.contains(&key) {
            continue;
        }
        if item.overwrites_empty {
            journal.overwritten_empty_files.push(item.display.clone());
        } else if item.op == PatchOp::Create {
            journal.created_files.push(item.display.clone());
        }
        if let Some(original) = &item.original {
            let snapshot = format!("{}.snapshot-{}.bin", patch.id, uuid::Uuid::new_v4());
            let snapshot_path = patch_snapshot_path(project, run_id, &snapshot);
            if let Err(error) = atomic_write_file(&snapshot_path, original) {
                for snapshot in &snapshots {
                    let _ = fs::remove_file(snapshot);
                }
                let file = &patch.files[item.operation - 1];
                return Err(operation_error(
                    item.operation,
                    file,
                    ServiceError::new(ServiceErrorCode::Io, error.to_string()),
                ));
            }
            snapshots.push(snapshot_path);
            journal.edited_files.push(EditedFileJournal {
                path: item.display.clone(),
                original_sha256: sha256(original),
                snapshot,
            });
        }
        let _ = index;
    }
    for directory in directory_paths {
        let (target, _) = resolve_in_project(&project.root, &directory)?;
        if new_directory_keys.insert(patch_path_key(&target)) {
            journal.created_directories.push(directory);
        }
    }
    journal.written_files = patch
        .files
        .iter()
        .map(|file| WrittenFileJournal {
            path: file.path.clone(),
            sha256: sha256(file.after.as_bytes()),
        })
        .collect();
    let journal_path = patch_journal_path(project, run_id, &patch.id);
    if let Err(error) = atomic_json(&journal_path, &journal) {
        for snapshot in &snapshots {
            let _ = fs::remove_file(snapshot);
        }
        return Err(error);
    }

    let mut created_directories = Vec::new();
    let mut written = Vec::new();
    for directory in directories {
        if let Err(error) = fs::create_dir(&directory) {
            return Err(io_error_after_writes(
                format!(
                    "Could not create directory {}: {error}",
                    directory.display()
                ),
                &written,
                &created_directories,
            ));
        }
        created_directories.push(path_relative_to(&root, &directory)?);
    }
    for item in &planned {
        if let Err(error) = write_workspace_target(&item.target, &item.bytes) {
            return Err(io_error_after_writes(
                format!(
                    "Could not write patch operation {} ({}): {error}",
                    item.operation, item.display
                ),
                &written,
                &created_directories,
            ));
        }
        written.push(item.display.clone());
    }

    Ok(PatchWriteReport {
        created_directories,
        written_files: written,
    })
}

pub fn patch_apply(
    project: &ProjectServices,
    run_id: &str,
    patch_id: &str,
    sink: &dyn EventSink,
) -> Result<PatchSummary, ServiceError> {
    let (mut patch, path) = patch_path(project, run_id, patch_id)?;
    super::validate_record_text(None, Some(&patch))?;
    if !matches!(patch.status, PatchStatus::Pending | PatchStatus::Failed) {
        return Err(ServiceError::new(
            ServiceErrorCode::InvalidTransition,
            "Only pending or journaled failed patches can be kept",
        ));
    }
    let journal_path = patch_journal_path(project, run_id, patch_id);
    if patch.status == PatchStatus::Failed {
        match fs::symlink_metadata(&journal_path) {
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err(ServiceError::new(
                    ServiceErrorCode::InvalidTransition,
                    "A failed patch without a journal cannot be kept",
                ))
            }
            Err(error) => {
                return Err(ServiceError::new(
                    ServiceErrorCode::Corrupt,
                    format!("Patch write journal is unreadable: {error}"),
                ))
            }
        }
    }
    let journal = read_patch_journal(project, run_id, &patch)?;
    if patch.status == PatchStatus::Failed && !journal_matches_patch(&patch, &journal) {
        return Err(ServiceError::new(
            ServiceErrorCode::Corrupt,
            "Failed patch journal does not match the recorded result",
        ));
    }
    patch.status = PatchStatus::Applied;
    patch.rev += 1;
    patch.applied_at = Some(now_ms());
    atomic_json(&path, &patch)?;
    for edited in &journal.edited_files {
        fs::remove_file(patch_snapshot_path(project, run_id, &edited.snapshot))
            .map_err(|error| ServiceError::new(ServiceErrorCode::Io, error.to_string()))?;
    }
    fs::remove_file(journal_path)
        .map_err(|error| ServiceError::new(ServiceErrorCode::Io, error.to_string()))?;
    let summary = patch.summary(false);
    sink.emit(ChangeEvent::PatchUpdated(summary.clone()));
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::{
        project::ProjectState,
        service_error::{NoopSink, RecordingSink},
    };

    #[test]
    fn apply_line_edit_edge_cases() {
        let insert = |text: &str, line, expect: Option<&str>, content: &str| {
            apply_line_edit(
                text,
                LineEdit::Insert {
                    line,
                    expect: expect.map(str::to_owned),
                },
                content,
            )
        };
        assert_eq!(insert("a\nb\n", 2, Some("b"), "x").unwrap(), "a\nx\nb\n");
        assert_eq!(insert("a\nb", 1, Some("a"), "x").unwrap(), "x\na\nb");
        assert_eq!(insert("a\n", 2, None, "x").unwrap(), "a\nx\n");
        assert_eq!(insert("a", 2, None, "x").unwrap(), "a\nx");
        assert_eq!(insert("", 1, None, "x\n").unwrap(), "x\n");
        assert!(insert("", 1, None, "").is_err());
        assert_eq!(
            insert("one\r\ntwo\nthree", 2, Some("two"), "x").unwrap(),
            "one\r\nx\r\ntwo\nthree"
        );
        assert_eq!(insert("x\n", 2, None, "a\nb").unwrap(), "x\na\nb\n");

        assert_eq!(
            insert("a\r\nb\r\n", 2, Some("b\r"), "x").unwrap(),
            "a\r\nx\r\nb\r\n"
        );
        assert_eq!(
            apply_line_edit(
                "a\nb\n",
                LineEdit::Replace {
                    start: 2,
                    end: 2,
                    expect: "b\r".into(),
                },
                "x",
            )
            .unwrap(),
            "a\nx\n"
        );
        assert_eq!(
            apply_line_edit(
                "a\nb\nc\n",
                LineEdit::Replace {
                    start: 2,
                    end: 3,
                    expect: "b\nc".into(),
                },
                "x\ny\n",
            )
            .unwrap(),
            "a\nx\ny\n"
        );
        assert_eq!(
            apply_line_edit(
                "a\nb\n",
                LineEdit::Replace {
                    start: 2,
                    end: 2,
                    expect: "b".into(),
                },
                "",
            )
            .unwrap(),
            "a\n"
        );
        assert_eq!(
            apply_line_edit(
                "a\nb",
                LineEdit::Replace {
                    start: 2,
                    end: 2,
                    expect: "b".into(),
                },
                "x",
            )
            .unwrap(),
            "a\nx"
        );
        assert_eq!(
            apply_line_edit(
                "a\nb\n",
                LineEdit::Replace {
                    start: 2,
                    end: 2,
                    expect: "b".into(),
                },
                "",
            )
            .unwrap(),
            "a\n"
        );
        assert!(apply_line_edit(
            "a\n",
            LineEdit::Replace {
                start: 0,
                end: 1,
                expect: "".into()
            },
            "x"
        )
        .is_err());
        assert!(apply_line_edit(
            "a\n",
            LineEdit::Replace {
                start: 2,
                end: 1,
                expect: "".into()
            },
            "x"
        )
        .is_err());
        assert!(insert("a\n", 3, None, "x").is_err());
    }

    #[test]
    fn shared_line_edit_fixture_matches_rust_service() {
        let cases: Vec<serde_json::Value> = serde_json::from_str(include_str!(
            "../../../../sdk/python/tests/fixtures/line_edits.json"
        ))
        .unwrap();
        for case in cases {
            let content = case["content"].as_str().unwrap();
            let edit = match case["op"].as_str().unwrap() {
                "insert" => LineEdit::Insert {
                    line: case["line"].as_u64().unwrap() as usize,
                    expect: case["expect"].as_str().map(str::to_owned),
                },
                "replace_lines" => LineEdit::Replace {
                    start: case["start"].as_u64().unwrap() as usize,
                    end: case["end"].as_u64().unwrap() as usize,
                    expect: case["expect"].as_str().unwrap().to_owned(),
                },
                op => panic!("unknown fixture operation: {op}"),
            };
            let result = apply_line_edit(case["input"].as_str().unwrap(), edit, content);
            if let Some(expected) = case["expected"].as_str() {
                assert_eq!(result.unwrap(), expected, "{}", case["name"]);
            } else {
                let error = result.unwrap_err();
                assert!(
                    error.contains(case["error"].as_str().unwrap()),
                    "{}: {error}",
                    case["name"]
                );
            }
        }
    }

    #[test]
    fn propose_line_edits_validate_and_stage_sequentially() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("lines.txt"), "top\nmiddle\nbottom").unwrap();
        let (_state, project, task_id) = test_project(dir.path());
        let sink = RecordingSink::default();

        let mismatch = propose(
            project.as_ref(),
            "line-mismatch",
            &task_id,
            dir.path(),
            vec![PatchEdit::ReplaceLines {
                path: "lines.txt".into(),
                start: 2,
                end: 2,
                expect: "wrong".into(),
                content: "changed".into(),
            }],
            "mismatch",
            None,
            &sink,
        )
        .unwrap_err();
        assert_eq!(mismatch.code, ServiceErrorCode::Validation);
        assert_eq!(
            fs::read_to_string(dir.path().join("lines.txt")).unwrap(),
            "top\nmiddle\nbottom"
        );

        let missing = propose(
            project.as_ref(),
            "line-missing",
            &task_id,
            dir.path(),
            vec![PatchEdit::Insert {
                path: "missing.txt".into(),
                line: 1,
                expect: None,
                content: "x".into(),
            }],
            "missing",
            None,
            &sink,
        )
        .unwrap_err();
        assert_eq!(missing.code, ServiceErrorCode::Validation);
        assert!(!dir.path().join("missing.txt").exists());

        let patch = propose(
            project.as_ref(),
            "line-sequential",
            &task_id,
            dir.path(),
            vec![
                PatchEdit::Replace {
                    path: "lines.txt".into(),
                    search: "middle".into(),
                    replace: "center".into(),
                },
                PatchEdit::Insert {
                    path: "lines.txt".into(),
                    line: 2,
                    expect: Some("center".into()),
                    content: "new".into(),
                },
                PatchEdit::Insert {
                    path: "lines.txt".into(),
                    line: 5,
                    expect: None,
                    content: "last".into(),
                },
            ],
            "sequential",
            None,
            &sink,
        )
        .unwrap();
        assert_eq!(patch.files[0].after, "top\nnew\ncenter\nbottom\nlast");
        assert_eq!(
            fs::read_to_string(dir.path().join("lines.txt")).unwrap(),
            "top\nnew\ncenter\nbottom\nlast"
        );

        fs::write(dir.path().join("order.txt"), "top\nmiddle\nbottom\n").unwrap();
        let bottom_to_top = propose(
            project.as_ref(),
            "line-bottom-up",
            &task_id,
            dir.path(),
            vec![
                PatchEdit::Insert {
                    path: "order.txt".into(),
                    line: 3,
                    expect: Some("bottom".into()),
                    content: "below".into(),
                },
                PatchEdit::Insert {
                    path: "order.txt".into(),
                    line: 1,
                    expect: Some("top".into()),
                    content: "above".into(),
                },
            ],
            "bottom to top",
            None,
            &sink,
        )
        .unwrap();
        assert_eq!(
            bottom_to_top.files[0].after,
            "above\ntop\nmiddle\nbelow\nbottom\n"
        );

        let denied = propose(
            project.as_ref(),
            "line-denied",
            &task_id,
            dir.path(),
            vec![PatchEdit::Insert {
                path: ".env".into(),
                line: 1,
                expect: None,
                content: "secret".into(),
            }],
            "denied",
            None,
            &sink,
        )
        .unwrap_err();
        assert_eq!(denied.code, ServiceErrorCode::Validation);
    }

    #[test]
    fn line_edit_second_propose_preserves_original_journal_base_and_counts_edits() {
        let dir = tempfile::tempdir().unwrap();
        let original = b"first\nsecond\n";
        fs::write(dir.path().join("lines.txt"), original).unwrap();
        let (_state, project, task_id) = test_project(dir.path());
        let sink = RecordingSink::default();
        create_test_running_patch(project.as_ref(), "line-repropose", &task_id).unwrap();
        let first = propose_patch(
            project.as_ref(),
            "line-repropose",
            &task_id,
            dir.path(),
            vec![PatchEdit::Insert {
                path: "lines.txt".into(),
                line: 2,
                expect: Some("second".into()),
                content: "inserted".into(),
            }],
            "first",
            None,
            &sink,
        )
        .unwrap();
        assert_eq!(first.proposed_edit_count, 1);
        let second = propose_patch(
            project.as_ref(),
            "line-repropose",
            &task_id,
            dir.path(),
            vec![PatchEdit::ReplaceLines {
                path: "lines.txt".into(),
                start: 1,
                end: 1,
                expect: "first".into(),
                content: "updated".into(),
            }],
            "second",
            None,
            &sink,
        )
        .unwrap();
        assert_eq!(second.proposed_edit_count, 2);
        assert_eq!(
            second.files[0].base_sha256.as_deref(),
            Some(sha256(original).as_str())
        );
        assert_eq!(second.files[0].after, "updated\ninserted\nsecond\n");
        assert_eq!(
            fs::read(dir.path().join("lines.txt")).unwrap(),
            b"updated\ninserted\nsecond\n"
        );
    }

    #[test]
    fn confinement_rejects_unsafe_paths_and_accepts_nested() {
        let dir = tempfile::tempdir().unwrap();
        for path in [
            r"C:\x",
            "/x",
            "../x",
            r"a\..\..\x",
            ".git/config",
            ".praide/tasks/x.json",
            ".env",
            ".ENV.local",
            "server.PEM",
            "id_rsa.pub",
        ] {
            assert!(resolve_in_project(dir.path(), path).is_err(), "{path}");
        }
        assert!(resolve_in_project(dir.path(), "src/nested.rs").is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn confinement_rejects_symlink_escape() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("escape")).unwrap();
        assert!(resolve_in_project(dir.path(), "escape/file.txt").is_err());
    }

    #[test]
    fn read_and_list_report_content_and_secret_omission() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("src")).unwrap();
        fs::write(dir.path().join("src/a.txt"), b"abcdef").unwrap();
        fs::write(dir.path().join(".env"), b"secret").unwrap();
        fs::write(dir.path().join(".praide"), b"secret").unwrap();
        let read = read_file(dir.path(), "src/a.txt", Some(3)).unwrap();
        assert_eq!(read.text, "abc");
        assert!(read.truncated);
        assert_eq!(read.bytes, 6);
        assert_eq!(read.sha256, sha256(b"abcdef"));
        let mut names = list_files(dir.path(), "", None).unwrap();
        names
            .retain(|entry| entry.name == "src" || entry.name == ".env" || entry.name == ".praide");
        assert_eq!(names.len(), 1);
    }

    #[test]
    fn read_rejects_binary_and_oversize() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("binary.txt"), [b'a', 0, b'b']).unwrap();
        assert_eq!(
            read_file(dir.path(), "binary.txt", None).unwrap_err().code,
            ServiceErrorCode::Validation
        );
        fs::write(dir.path().join("large.txt"), vec![b'x'; 6 * 1024 * 1024]).unwrap();
        assert_eq!(
            read_file(dir.path(), "large.txt", None).unwrap_err().code,
            ServiceErrorCode::Validation
        );
    }

    #[test]
    fn list_caps_entries_and_omits_denied_names() {
        let dir = tempfile::tempdir().unwrap();
        for name in [
            ".git",
            ".praide",
            ".env",
            ".ENV.local",
            "server.PEM",
            "id_rsa.pub",
        ] {
            fs::create_dir_all(dir.path().join(name)).ok();
        }
        for index in 0..4 {
            fs::write(dir.path().join(format!("file-{index}.txt")), b"x").unwrap();
        }
        let entries = list_files(dir.path(), "", Some(2)).unwrap();
        assert_eq!(entries.len(), 2);
        assert!(entries.iter().all(|entry| !is_denied_name(&entry.name)));
        assert!(entries
            .iter()
            .all(|entry| entry.name != ".git" && entry.name != ".praide"));
    }

    #[test]
    fn propose_two_edits_and_apply_create_modify() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("one.txt"), "alpha beta").unwrap();
        let state = ProjectState::default();
        state.open(dir.path(), NoopSink).unwrap();
        let project = state.services().unwrap();
        let task = project.tasks.get(
            &project
                .tasks
                .list()
                .unwrap()
                .records
                .first()
                .map(|item| item.id.clone())
                .unwrap_or_else(|| "missing".into()),
        );
        let task_id = if let Ok(task) = task {
            task.id
        } else {
            crate::types::task::TaskItem::new("task").id
        };
        let sink = RecordingSink::default();
        let patch = propose(
            project.as_ref(),
            "run-1",
            &task_id,
            &project.root.join(".praide/runs/run-1"),
            vec![
                PatchEdit::Replace {
                    path: "one.txt".into(),
                    search: "alpha".into(),
                    replace: "gamma".into(),
                },
                PatchEdit::Replace {
                    path: "one.txt".into(),
                    search: "beta".into(),
                    replace: "delta".into(),
                },
                PatchEdit::Write {
                    path: "new.txt".into(),
                    content: "created".into(),
                },
            ],
            "Edit files",
            None,
            &sink,
        );
        let patch = match patch {
            Ok(patch) => patch,
            Err(_) => {
                let mut task = crate::types::task::TaskItem::new("task");
                task.id = task_id;
                let task = project.tasks.create(task).unwrap();
                propose(
                    project.as_ref(),
                    "run-1",
                    &task.id,
                    &project.root.join(".praide/runs/run-1"),
                    vec![
                        PatchEdit::Replace {
                            path: "one.txt".into(),
                            search: "alpha".into(),
                            replace: "gamma".into(),
                        },
                        PatchEdit::Replace {
                            path: "one.txt".into(),
                            search: "beta".into(),
                            replace: "delta".into(),
                        },
                        PatchEdit::Write {
                            path: "new.txt".into(),
                            content: "created".into(),
                        },
                    ],
                    "Edit files",
                    None,
                    &sink,
                )
                .unwrap()
            }
        };
        assert_eq!(
            fs::read_to_string(dir.path().join("one.txt")).unwrap(),
            "gamma delta"
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("new.txt")).unwrap(),
            "created"
        );
        let summary = patch_apply(project.as_ref(), "run-1", &patch.id, &sink).unwrap();
        assert_eq!(summary.status, PatchStatus::Applied);
        assert_eq!(
            fs::read_to_string(dir.path().join("one.txt")).unwrap(),
            "gamma delta"
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("new.txt")).unwrap(),
            "created"
        );
    }

    fn test_project(root: &Path) -> (ProjectState, std::sync::Arc<ProjectServices>, String) {
        let state = ProjectState::default();
        state.open(root, NoopSink).unwrap();
        let project = state.services().unwrap();
        let mut task = crate::types::task::TaskItem::new("patch task");
        task.id = "patch-task".into();
        let task = project.tasks.create(task).unwrap();
        (state, project, task.id)
    }

    fn thinking_test_fixture() -> (
        tempfile::TempDir,
        std::sync::Arc<ProjectServices>,
        String,
        PathBuf,
    ) {
        let directory = tempfile::tempdir().unwrap();
        let (_state, project, task_id) = test_project(directory.path());
        create_test_running_patch(project.as_ref(), "reader-run", &task_id).unwrap();
        let patch = patch_records(project.as_ref(), "reader-run")
            .unwrap()
            .remove(0)
            .1;
        let path = patch_directory(project.as_ref(), "reader-run").join("1.thinking.jsonl");
        (directory, project, patch.id, path)
    }

    fn thinking_line(at: u64, subtask_id: Option<&str>, text: &str) -> Vec<u8> {
        let mut bytes = serde_json::to_vec(&serde_json::json!({
            "at": at,
            "subtaskId": subtask_id,
            "text": text,
        }))
        .unwrap();
        bytes.push(b'\n');
        bytes
    }

    #[test]
    fn patch_view_omits_file_text_and_keeps_record_fields_and_journaled() {
        let (_directory, project, patch_id, _) = thinking_test_fixture();
        let (mut patch, record_path) =
            patch_path(project.as_ref(), "reader-run", &patch_id).unwrap();
        patch.attempt = 3;
        patch.input = Some(PatchInput {
            kind: PatchInputKind::Feedback,
            text: "feedback".into(),
            task_rev: 4,
            task_hash: "hash".into(),
            attachments: vec![PatchAttachment {
                path: "input.txt".into(),
            }],
        });
        patch.result = Some(PatchResult {
            outcome: PatchResultOutcome::NeedsReview,
            summary: Some("done".into()),
            reason: None,
        });
        patch.steps = vec![serde_json::from_value(serde_json::json!({
            "subtaskId": "step-1", "startedAt": 5, "files": []
        }))
        .unwrap()];
        patch.files = vec![PatchFile {
            path: "src/main.rs".into(),
            op: PatchOp::Modify,
            base_sha256: Some("base".into()),
            before: Some("before".into()),
            after: "after".into(),
        }];
        atomic_json(&record_path, &patch).unwrap();
        fs::write(
            patch_journal_path(project.as_ref(), "reader-run", &patch_id),
            "{}",
        )
        .unwrap();
        let view =
            serde_json::to_value(patch_view(project.as_ref(), "reader-run", &patch_id).unwrap())
                .unwrap();
        assert_eq!(
            view["files"],
            serde_json::json!([{ "path": "src/main.rs", "op": "modify" }])
        );
        assert_eq!(view["steps"][0]["subtaskId"], "step-1");
        assert_eq!(view["input"]["text"], "feedback");
        assert_eq!(view["result"]["summary"], "done");
        assert_eq!(view["attempt"], 3);
        assert_eq!(view["journaled"], true);
        assert!(view["files"][0].get("before").is_none());
        assert!(view["files"][0].get("after").is_none());
        assert!(view["files"][0].get("baseSha256").is_none());
    }

    #[test]
    fn patch_view_unknown_patch_returns_not_found_and_bad_ids_return_validation() {
        let (_directory, project, patch_id, _) = thinking_test_fixture();
        assert_eq!(
            patch_view(project.as_ref(), "reader-run", "missing")
                .unwrap_err()
                .code,
            ServiceErrorCode::NotFound
        );
        assert_eq!(
            patch_view(project.as_ref(), "bad/id", &patch_id)
                .unwrap_err()
                .code,
            ServiceErrorCode::Validation
        );
        assert_eq!(
            patch_view(project.as_ref(), "reader-run", "bad/id")
                .unwrap_err()
                .code,
            ServiceErrorCode::Validation
        );
    }

    #[test]
    fn patch_thinking_missing_file_at_zero_returns_empty_without_reset() {
        let (_directory, project, patch_id, _) = thinking_test_fixture();
        let chunk = read_patch_thinking(project.as_ref(), "reader-run", &patch_id, 0).unwrap();
        assert!(chunk.entries.is_empty());
        assert_eq!(chunk.next_offset, 0);
        assert!(!chunk.reset);
    }

    #[test]
    fn patch_thinking_reads_entries_with_step_id_and_null() {
        let (_directory, project, patch_id, path) = thinking_test_fixture();
        let mut bytes = thinking_line(1, Some("step-1"), "with step");
        bytes.extend(thinking_line(2, None, "without step"));
        fs::write(path, bytes).unwrap();
        let chunk = read_patch_thinking(project.as_ref(), "reader-run", &patch_id, 0).unwrap();
        assert_eq!(chunk.entries.len(), 2);
        assert_eq!(chunk.entries[0].subtask_id.as_deref(), Some("step-1"));
        assert_eq!(chunk.entries[1].subtask_id, None);
    }

    #[test]
    fn patch_thinking_continuing_from_next_offset_returns_only_new_lines() {
        let (_directory, project, patch_id, path) = thinking_test_fixture();
        let first = thinking_line(1, None, "first");
        let first_len = first.len() as u64;
        let mut bytes = first;
        bytes.extend(thinking_line(2, None, "second"));
        fs::write(path, bytes).unwrap();
        assert_eq!(
            read_patch_thinking(project.as_ref(), "reader-run", &patch_id, 0)
                .unwrap()
                .entries
                .len(),
            2
        );
        let continued =
            read_patch_thinking(project.as_ref(), "reader-run", &patch_id, first_len).unwrap();
        assert_eq!(continued.entries.len(), 1);
        assert_eq!(continued.entries[0].text, "second");
    }

    #[test]
    fn patch_thinking_holds_partial_trailing_line_until_newline() {
        let (_directory, project, patch_id, path) = thinking_test_fixture();
        let first = thinking_line(1, None, "complete");
        let mut bytes = first.clone();
        bytes.extend(br#"{"at":2,"subtaskId":null,"text":"partial"}"#);
        fs::write(&path, &bytes).unwrap();
        let chunk = read_patch_thinking(project.as_ref(), "reader-run", &patch_id, 0).unwrap();
        assert_eq!(chunk.entries.len(), 1);
        assert_eq!(chunk.next_offset, first.len() as u64);
        bytes.push(b'\n');
        fs::write(path, bytes).unwrap();
        assert_eq!(
            read_patch_thinking(project.as_ref(), "reader-run", &patch_id, chunk.next_offset)
                .unwrap()
                .entries[0]
                .text,
            "partial"
        );
    }

    #[test]
    fn patch_thinking_offset_past_end_resets_and_restarts_at_zero() {
        let (_directory, project, patch_id, path) = thinking_test_fixture();
        fs::write(path, thinking_line(1, None, "restart")).unwrap();
        let chunk = read_patch_thinking(project.as_ref(), "reader-run", &patch_id, 999).unwrap();
        assert!(chunk.reset);
        assert_eq!(chunk.entries[0].text, "restart");
    }

    #[test]
    fn patch_thinking_missing_file_with_nonzero_offset_resets() {
        let (_directory, project, patch_id, _) = thinking_test_fixture();
        let chunk = read_patch_thinking(project.as_ref(), "reader-run", &patch_id, 1).unwrap();
        assert!(chunk.reset);
        assert!(chunk.entries.is_empty());
        assert_eq!(chunk.next_offset, 0);
    }

    #[test]
    fn patch_thinking_pages_over_262144_bytes_without_loss_or_duplication() {
        let (_directory, project, patch_id, path) = thinking_test_fixture();
        let mut bytes = Vec::new();
        for index in 0..7000 {
            bytes.extend(thinking_line(index, None, "page"));
        }
        assert!(bytes.len() > 262_144);
        fs::write(path, bytes.clone()).unwrap();
        let mut offset = 0;
        let mut received = Vec::new();
        while offset < bytes.len() as u64 {
            let chunk =
                read_patch_thinking(project.as_ref(), "reader-run", &patch_id, offset).unwrap();
            assert!(chunk.next_offset > offset);
            offset = chunk.next_offset;
            received.extend(chunk.entries.into_iter().map(|entry| entry.at));
        }
        assert_eq!(received, (0..7000).collect::<Vec<_>>());
        assert_eq!(offset, bytes.len() as u64);
    }

    #[test]
    fn patch_thinking_returns_single_line_longer_than_page_limit() {
        let (_directory, project, patch_id, path) = thinking_test_fixture();
        let text = "x".repeat(300_000);
        let bytes = thinking_line(7, None, &text);
        fs::write(path, &bytes).unwrap();
        let chunk = read_patch_thinking(project.as_ref(), "reader-run", &patch_id, 0).unwrap();
        assert_eq!(chunk.entries.len(), 1);
        assert_eq!(chunk.entries[0].text.len(), text.len());
        assert_eq!(chunk.next_offset, bytes.len() as u64);
    }

    #[test]
    fn patch_thinking_skips_malformed_line_but_advances_offset() {
        let (_directory, project, patch_id, path) = thinking_test_fixture();
        let first = thinking_line(1, None, "valid");
        let mut bytes = first;
        bytes.extend(b"not-json\n");
        bytes.extend(thinking_line(3, None, "also valid"));
        let expected_len = bytes.len() as u64;
        fs::write(path, bytes).unwrap();
        let chunk = read_patch_thinking(project.as_ref(), "reader-run", &patch_id, 0).unwrap();
        assert_eq!(
            chunk
                .entries
                .iter()
                .map(|entry| entry.at)
                .collect::<Vec<_>>(),
            vec![1, 3]
        );
        assert_eq!(chunk.next_offset, expected_len);
    }

    #[test]
    fn run_patch_limit_allows_one_hundred_and_rejects_the_next_patch() {
        let directory = tempfile::tempdir().unwrap();
        let (state, project, task_id) = test_project(directory.path());
        let task = project.tasks.get(&task_id).unwrap();
        let sink = RecordingSink::default();
        let patch_dir = patch_directory(project.as_ref(), "patch-limit");
        fs::create_dir_all(&patch_dir).unwrap();
        fs::write(patch_dir.join("1.thinking.jsonl"), "not a patch record").unwrap();
        assert!(patch_records(project.as_ref(), "patch-limit")
            .unwrap()
            .is_empty());

        for index in 1..=MAX_PATCHES_PER_RUN {
            let input = PatchInput {
                kind: PatchInputKind::Task,
                text: String::new(),
                task_rev: task.rev,
                task_hash: crate::services::runs::plan::task_hash(&task).unwrap(),
                attachments: Vec::new(),
            };
            create_running_patch_at(project.as_ref(), "patch-limit", &task, index, input, &sink)
                .unwrap();
        }
        assert!(sink.events().iter().any(|event| matches!(
            event,
            ChangeEvent::PatchCreated(summary) if !summary.journaled
        )));

        let error = create_running_patch_at(
            project.as_ref(),
            "patch-limit",
            &task,
            MAX_PATCHES_PER_RUN + 1,
            PatchInput {
                kind: PatchInputKind::Task,
                text: String::new(),
                task_rev: task.rev,
                task_hash: crate::services::runs::plan::task_hash(&task).unwrap(),
                attachments: Vec::new(),
            },
            &sink,
        )
        .unwrap_err();
        assert_eq!(error.code, ServiceErrorCode::Validation);
        assert_eq!(error.message, "Run has reached the 100 patch limit");
        assert_eq!(
            patch_records(project.as_ref(), "patch-limit")
                .unwrap()
                .len(),
            100
        );
        state.close().unwrap();
    }

    #[test]
    fn patch_thinking_appends_to_file_across_resume_and_enforces_four_megabytes() {
        let dir = tempfile::tempdir().unwrap();
        let (state, project, task_id) = test_project(dir.path());
        let sink = RecordingSink::default();
        create_test_running_patch(project.as_ref(), "thinking-run", &task_id).unwrap();
        let (_, patch) = patch_records(project.as_ref(), "thinking-run")
            .unwrap()
            .remove(0);
        let thinking_path =
            patch_directory(project.as_ref(), "thinking-run").join("1.thinking.jsonl");

        let rev_before = patch_get(project.as_ref(), "thinking-run", &patch.id)
            .unwrap()
            .rev;
        append_patch_thinking(project.as_ref(), "thinking-run", "outside step").unwrap();
        let first_line: serde_json::Value = serde_json::from_slice(
            fs::read(&thinking_path)
                .unwrap()
                .strip_suffix(b"\n")
                .unwrap(),
        )
        .unwrap();
        assert!(first_line["subtaskId"].is_null());
        assert_eq!(
            patch_get(project.as_ref(), "thinking-run", &patch.id)
                .unwrap()
                .rev,
            rev_before
        );
        assert!(sink.take().is_empty());

        start_patch_step(project.as_ref(), "thinking-run", "subtask-1", 1, &sink).unwrap();
        let rev_before = patch_get(project.as_ref(), "thinking-run", &patch.id)
            .unwrap()
            .rev;
        sink.take();
        append_patch_thinking(project.as_ref(), "thinking-run", "inside step").unwrap();
        let lines = fs::read_to_string(&thinking_path)
            .unwrap()
            .lines()
            .map(serde_json::from_str::<serde_json::Value>)
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(lines[1]["subtaskId"], "subtask-1");
        assert_eq!(
            patch_get(project.as_ref(), "thinking-run", &patch.id)
                .unwrap()
                .rev,
            rev_before
        );
        assert!(sink.take().is_empty());
        finish_patch_step(
            project.as_ref(),
            "thinking-run",
            "subtask-1",
            crate::services::service_error::RunOutcome::NeedsReview,
            None,
            None,
            2,
            &sink,
        )
        .unwrap();

        let first_process_text = "x".repeat(1_800_000);
        append_patch_thinking(project.as_ref(), "thinking-run", &first_process_text).unwrap();
        let journal_path = patch_directory(project.as_ref(), "thinking-run")
            .join(format!("{}.journal.json", patch.id));
        fs::write(&journal_path, "{}").unwrap();
        state.close().unwrap();

        let reopened_state = ProjectState::default();
        reopened_state.open(dir.path(), sink.clone()).unwrap();
        let reopened_project = reopened_state.services().unwrap();
        assert_eq!(
            patch_get(&reopened_project, "thinking-run", &patch.id)
                .unwrap()
                .status,
            PatchStatus::Failed
        );
        let task = reopened_project.tasks.get(&task_id).unwrap();
        let resumed = reopen_failed_patch(
            &reopened_project,
            "thinking-run",
            &patch.id,
            PatchInput {
                kind: PatchInputKind::Task,
                text: String::new(),
                task_rev: task.rev,
                task_hash: "retry".into(),
                attachments: Vec::new(),
            },
            true,
            &sink,
        )
        .unwrap();
        assert_eq!(resumed.attempt, 2);

        let ceiling = (super::super::MAX_PATCH_STORED_TEXT_BYTES * 4) as u64;
        let existing_len = fs::metadata(&thinking_path).unwrap().len();
        let empty_line = serde_json::to_vec(&serde_json::json!({
            "at": now_ms(),
            "subtaskId": null,
            "text": ""
        }))
        .unwrap()
        .len() as u64
            + 1;
        let second_process_text = "y".repeat((ceiling - existing_len - empty_line) as usize);
        append_patch_thinking(&reopened_project, "thinking-run", &second_process_text).unwrap();
        assert_eq!(fs::metadata(&thinking_path).unwrap().len(), ceiling);
        assert_eq!(
            append_patch_thinking(&reopened_project, "thinking-run", "over limit")
                .unwrap_err()
                .code,
            ServiceErrorCode::Validation
        );
        reopened_state.close().unwrap();
    }

    #[test]
    fn feedback_validation_checks_text_attachments_paths_and_unknown_fields() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("input.txt"), "file").unwrap();
        fs::create_dir(dir.path().join("folder")).unwrap();
        fs::write(outside.path().join("outside.txt"), "outside").unwrap();

        let (text, attachments) = validate_feedback(
            dir.path(),
            RunFeedback {
                text: Some(String::new()),
                attachments: Some(vec![PatchAttachment {
                    path: "input.txt".into(),
                }]),
            },
        )
        .unwrap();
        assert!(text.is_empty());
        assert_eq!(attachments[0].path, "input.txt");

        let cases = [
            RunFeedback {
                text: None,
                attachments: None,
            },
            RunFeedback {
                text: Some("x".repeat(super::super::MAX_PATCH_STORED_TEXT_BYTES + 1)),
                attachments: None,
            },
            RunFeedback {
                text: None,
                attachments: Some(
                    (0..21)
                        .map(|_| PatchAttachment {
                            path: "input.txt".into(),
                        })
                        .collect(),
                ),
            },
            RunFeedback {
                text: None,
                attachments: Some(vec![PatchAttachment {
                    path: ".env".into(),
                }]),
            },
            RunFeedback {
                text: None,
                attachments: Some(vec![PatchAttachment {
                    path: "missing.txt".into(),
                }]),
            },
            RunFeedback {
                text: None,
                attachments: Some(vec![PatchAttachment {
                    path: "folder".into(),
                }]),
            },
            RunFeedback {
                text: None,
                attachments: Some(vec![
                    PatchAttachment {
                        path: "input.txt".into(),
                    },
                    PatchAttachment {
                        path: "./input.txt".into(),
                    },
                ]),
            },
            RunFeedback {
                text: None,
                attachments: Some(vec![PatchAttachment {
                    path: outside
                        .path()
                        .join("outside.txt")
                        .to_string_lossy()
                        .into_owned(),
                }]),
            },
        ];
        for feedback in cases {
            assert_eq!(
                validate_feedback(dir.path(), feedback).unwrap_err().code,
                ServiceErrorCode::Validation
            );
        }

        assert!(serde_json::from_value::<RunFeedback>(serde_json::json!({
            "text":"feedback",
            "unexpected":true
        }))
        .is_err());
        assert!(serde_json::from_value::<RunFeedback>(serde_json::json!({
            "attachments":[{"path":"input.txt","unexpected":true}]
        }))
        .is_err());
    }

    #[test]
    fn proposed_edit_count_is_persisted_and_enforced_across_processes() {
        const CHILD_ROOT: &str = "PRAIDE_EDIT_COUNT_CHILD_ROOT";
        if let Some(root) = std::env::var_os(CHILD_ROOT) {
            let state = ProjectState::default();
            state.open(Path::new(&root), NoopSink).unwrap();
            let project = state.services().unwrap();
            let task = project.tasks.get("patch-task").unwrap();
            let (_, failed) = patch_records(&project, "run-edit-count")
                .unwrap()
                .pop()
                .unwrap();
            let journaled = patch_has_journal(&project, "run-edit-count", &failed.id).unwrap();
            reopen_failed_patch(
                &project,
                "run-edit-count",
                &failed.id,
                failed.input.clone().unwrap(),
                journaled,
                &NoopSink,
            )
            .unwrap();

            for expected in [200] {
                let patch = propose_patch(
                    &project,
                    "run-edit-count",
                    &task.id,
                    &project.root,
                    (0..50)
                        .map(|_| PatchEdit::Write {
                            path: "same.txt".into(),
                            content: format!("count-{expected}"),
                        })
                        .collect(),
                    "edit",
                    None,
                    &NoopSink,
                )
                .unwrap();
                assert_eq!(patch.proposed_edit_count, expected);
            }
            let error = propose_patch(
                &project,
                "run-edit-count",
                &task.id,
                &project.root,
                vec![PatchEdit::Write {
                    path: "same.txt".into(),
                    content: "too many".into(),
                }],
                "edit",
                None,
                &NoopSink,
            )
            .unwrap_err();
            assert_eq!(error.code, ServiceErrorCode::Validation);
            assert!(error.message.contains("at most 200 edits"));
            assert_eq!(
                patch_get(&project, "run-edit-count", &failed.id)
                    .unwrap()
                    .proposed_edit_count,
                200
            );
            return;
        }

        let dir = tempfile::tempdir().unwrap();
        let (state, project, task_id) = test_project(dir.path());
        let task = project.tasks.get(&task_id).unwrap();
        let input = PatchInput {
            kind: PatchInputKind::Task,
            text: String::new(),
            task_rev: task.rev,
            task_hash: crate::services::runs::plan::task_hash(&task).unwrap(),
            attachments: Vec::new(),
        };
        let sink = RecordingSink::default();
        create_running_patch_at(project.as_ref(), "run-edit-count", &task, 1, input, &sink)
            .unwrap();

        for expected in [50, 100, 150] {
            let patch = propose_patch(
                project.as_ref(),
                "run-edit-count",
                &task_id,
                &project.root,
                (0..50)
                    .map(|_| PatchEdit::Write {
                        path: "same.txt".into(),
                        content: format!("count-{expected}"),
                    })
                    .collect(),
                "edit",
                None,
                &sink,
            )
            .unwrap();
            assert_eq!(patch.proposed_edit_count, expected);
        }
        state.close().unwrap();

        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("proposed_edit_count_is_persisted_and_enforced_across_processes")
            .env(CHILD_ROOT, dir.path())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "child test process failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn write_test_run(root: &Path, run_id: &str, task_id: &str) -> PathBuf {
        let run = crate::services::runs::RunRecord {
            run_id: run_id.into(),
            task_id: Some(task_id.into()),
            workflow: "default".into(),
            source: crate::services::runs::workflows::WorkflowSource::Project,
            script_hash: "test".into(),
            started_at: 1,
            ended_at: Some(2),
            outcome: Some(crate::services::service_error::RunOutcome::NeedsReview),
            reason: None,
            summary: None,
            steps: Vec::new(),
            task_snapshot: Default::default(),
            conversation_summary: None,
        };
        let directory = root.join(".praide").join("runs").join(run_id);
        fs::create_dir_all(&directory).unwrap();
        fs::write(
            directory.join("run.json"),
            serde_json::to_vec(&run).unwrap(),
        )
        .unwrap();
        directory
    }

    fn mark_patch_failed(project: &ProjectServices, run_id: &str, patch_id: &str) {
        let (mut patch, path) = patch_path(project, run_id, patch_id).unwrap();
        patch.status = PatchStatus::Failed;
        patch.result = Some(PatchResult {
            outcome: PatchResultOutcome::Failed,
            summary: None,
            reason: Some("test failure".into()),
        });
        patch.rev += 1;
        atomic_json(&path, &patch).unwrap();
    }

    fn bare_patch(run_id: &str, id: &str, task_id: &str, title: &str) -> Patch {
        Patch {
            id: id.into(),
            run_id: run_id.into(),
            task_id: Some(task_id.into()),
            rev: 1,
            attempt: 1,
            input: None,
            result: None,
            finished_at: None,
            title: title.into(),
            summary: None,
            status: PatchStatus::Running,
            created_at: 1,
            applied_at: None,
            files: Vec::new(),
            steps: Vec::new(),
            proposed_edit_count: 0,
        }
    }

    #[test]
    fn patch_steps_round_trip_with_zero_one_and_three_steps() {
        let patch = bare_patch("run-steps", "patch", "task", "steps");
        let empty: Patch = serde_json::from_value(serde_json::to_value(&patch).unwrap()).unwrap();
        assert!(empty.steps.is_empty());

        for count in [1_usize, 3] {
            let mut patch = patch.clone();
            patch.steps = (0..count)
                .map(|index| PatchStep {
                    subtask_id: format!("subtask-{index}"),
                    started_at: index as u64 + 1,
                    finished_at: (index > 0).then_some(index as u64 + 2),
                    result: Some(PatchStepResult {
                        outcome: crate::services::service_error::RunOutcome::NeedsReview,
                        summary: Some(format!("summary-{index}")),
                        reason: None,
                    }),
                    files: vec![PatchStepFile {
                        path: format!("file-{index}.txt"),
                        op: PatchOp::Modify,
                    }],
                })
                .collect();
            let loaded: Patch =
                serde_json::from_value(serde_json::to_value(&patch).unwrap()).unwrap();
            assert_eq!(loaded.steps, patch.steps);
        }
    }

    #[test]
    fn running_patch_recovery_fails_patch_and_closes_its_open_step() {
        let dir = tempfile::tempdir().unwrap();
        let (state, project, task_id) = test_project(dir.path());
        let sink = RecordingSink::default();
        create_test_running_patch(project.as_ref(), "run-recovery", &task_id).unwrap();
        start_patch_step(project.as_ref(), "run-recovery", "subtask", 10, &sink).unwrap();
        let running = patch_list(project.as_ref(), "run-recovery").unwrap();
        assert_eq!(running.len(), 1);
        assert_eq!(running[0].status, PatchStatus::Running);
        assert!(!running[0].journaled);
        fs::write(
            patch_journal_path(project.as_ref(), "run-recovery", &running[0].id),
            "{}",
        )
        .unwrap();
        assert!(patch_list(project.as_ref(), "run-recovery").unwrap()[0].journaled);
        fs::write(
            patch_directory(project.as_ref(), "run-recovery").join("2.thinking.jsonl"),
            "{\"at\":1,\"subtaskId\":null,\"text\":\"sidecar\"}\n",
        )
        .unwrap();

        state.close().unwrap();
        let reopened = ProjectState::default();
        reopened.open(dir.path(), sink.clone()).unwrap();
        let project = reopened.services().unwrap();

        let recovered = patch_get(&project, "run-recovery", &running[0].id).unwrap();
        assert_eq!(patch_records(&project, "run-recovery").unwrap().len(), 1);
        assert_eq!(patch_list(&project, "run-recovery").unwrap().len(), 1);
        assert_eq!(recovered.status, PatchStatus::Failed);
        assert!(patch_list(&project, "run-recovery").unwrap()[0].journaled);
        assert_eq!(
            recovered
                .result
                .as_ref()
                .and_then(|result| result.reason.as_deref()),
            Some("interrupted (app closed during run)")
        );
        assert_eq!(recovered.rev, 3);
        assert!(recovered.steps[0].finished_at.is_some());
        assert_eq!(
            recovered.steps[0]
                .result
                .as_ref()
                .and_then(|result| result.reason.as_deref()),
            Some("interrupted")
        );
        assert!(sink.events().iter().any(|event| matches!(
            event,
            ChangeEvent::PatchUpdated(summary)
                if summary.id == recovered.id
                    && summary.rev == recovered.rev
                    && summary.journaled
        )));
    }

    #[test]
    fn failed_patches_require_journals_for_keep_and_discard() {
        let dir = tempfile::tempdir().unwrap();
        let (_state, project, task_id) = test_project(dir.path());
        let sink = RecordingSink::default();
        let keep = propose(
            project.as_ref(),
            "run-failed-keep",
            &task_id,
            &project.root,
            vec![PatchEdit::Write {
                path: "keep.txt".into(),
                content: "kept".into(),
            }],
            "keep",
            None,
            &sink,
        )
        .unwrap();
        assert!(sink.events().iter().any(|event| matches!(
            event,
            ChangeEvent::PatchUpdated(summary)
                if summary.id == keep.id
                    && summary.status == PatchStatus::Pending
                    && summary.journaled
        )));
        assert!(patch_list(project.as_ref(), "run-failed-keep").unwrap()[0].journaled);
        mark_patch_failed(project.as_ref(), "run-failed-keep", &keep.id);
        assert!(patch_list(project.as_ref(), "run-failed-keep").unwrap()[0].journaled);
        let kept = patch_apply(project.as_ref(), "run-failed-keep", &keep.id, &sink).unwrap();
        assert_eq!(kept.status, PatchStatus::Applied);
        assert!(!kept.journaled);
        assert!(!patch_list(project.as_ref(), "run-failed-keep").unwrap()[0].journaled);
        assert_eq!(kept.rev, 5);
        assert!(sink.events().iter().any(|event| matches!(
            event,
            ChangeEvent::PatchUpdated(summary)
                if summary.id == kept.id
                    && summary.rev == kept.rev
                    && summary.status == PatchStatus::Applied
                    && !summary.journaled
        )));
        assert_eq!(
            patch_get(project.as_ref(), "run-failed-keep", &keep.id)
                .unwrap()
                .result
                .unwrap()
                .outcome,
            PatchResultOutcome::Failed
        );

        let discard = propose(
            project.as_ref(),
            "run-failed-discard",
            &task_id,
            &project.root,
            vec![PatchEdit::Write {
                path: "discard.txt".into(),
                content: "discarded".into(),
            }],
            "discard",
            None,
            &sink,
        )
        .unwrap();
        assert!(sink.events().iter().any(|event| matches!(
            event,
            ChangeEvent::PatchUpdated(summary)
                if summary.id == discard.id
                    && summary.status == PatchStatus::Pending
                    && summary.journaled
        )));
        assert!(patch_list(project.as_ref(), "run-failed-discard").unwrap()[0].journaled);
        mark_patch_failed(project.as_ref(), "run-failed-discard", &discard.id);
        let discarded = patch_discard(
            project.as_ref(),
            "run-failed-discard",
            &discard.id,
            false,
            &sink,
        )
        .unwrap();
        assert_eq!(discarded.status, PatchStatus::Discarded);
        assert!(!discarded.journaled);
        assert!(!patch_list(project.as_ref(), "run-failed-discard").unwrap()[0].journaled);
        assert_eq!(discarded.rev, 5);
        assert!(sink.events().iter().any(|event| matches!(
            event,
            ChangeEvent::PatchUpdated(summary)
                if summary.id == discarded.id
                    && summary.rev == discarded.rev
                    && summary.status == PatchStatus::Discarded
                    && !summary.journaled
        )));
        assert!(!dir.path().join("discard.txt").exists());
        assert_eq!(
            patch_get(project.as_ref(), "run-failed-discard", &discard.id)
                .unwrap()
                .result
                .unwrap()
                .outcome,
            PatchResultOutcome::Failed
        );

        let mut missing = bare_patch("run-failed-empty", "failed-empty", &task_id, "empty");
        missing.status = PatchStatus::Failed;
        let missing_dir = patch_directory(project.as_ref(), "run-failed-empty");
        fs::create_dir_all(&missing_dir).unwrap();
        atomic_json(&missing_dir.join("1.json"), &missing).unwrap();
        assert!(!patch_list(project.as_ref(), "run-failed-empty").unwrap()[0].journaled);
        assert_eq!(
            patch_apply(project.as_ref(), "run-failed-empty", &missing.id, &sink)
                .unwrap_err()
                .code,
            ServiceErrorCode::InvalidTransition
        );
        assert_eq!(
            patch_discard(
                project.as_ref(),
                "run-failed-empty",
                &missing.id,
                false,
                &sink
            )
            .unwrap_err()
            .code,
            ServiceErrorCode::InvalidTransition
        );
    }

    #[test]
    fn consecutive_proposals_keep_first_snapshot_and_create_op() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("edit.txt"), "original").unwrap();
        let (_state, project, task_id) = test_project(dir.path());
        let sink = RecordingSink::default();
        create_test_running_patch(project.as_ref(), "run-merge", &task_id).unwrap();
        let mut edit_count = 0;
        let first = propose_with_edit_count(
            project.as_ref(),
            "run-merge",
            &task_id,
            &project.root,
            vec![
                PatchEdit::Write {
                    path: "edit.txt".into(),
                    content: "intermediate".into(),
                },
                PatchEdit::Write {
                    path: "new.txt".into(),
                    content: "created intermediate".into(),
                },
            ],
            "first title",
            Some("first summary".into()),
            &sink,
            &mut edit_count,
        )
        .unwrap();
        let second = propose_with_edit_count(
            project.as_ref(),
            "run-merge",
            &task_id,
            &project.root,
            vec![
                PatchEdit::Write {
                    path: "edit.txt".into(),
                    content: "latest".into(),
                },
                PatchEdit::Write {
                    path: "new.txt".into(),
                    content: "created latest".into(),
                },
            ],
            "overwritten title",
            Some("overwritten summary".into()),
            &sink,
            &mut edit_count,
        )
        .unwrap();
        assert_eq!(first.id, second.id);
        assert_eq!(second.title, "first title");
        assert_eq!(second.summary.as_deref(), Some("first summary"));
        let edited = second
            .files
            .iter()
            .find(|file| file.path == "edit.txt")
            .unwrap();
        assert_eq!(edited.op, PatchOp::Modify);
        assert_eq!(edited.before.as_deref(), Some("original"));
        assert_eq!(
            edited.base_sha256.as_deref(),
            Some(sha256(b"original").as_str())
        );
        assert_eq!(edited.after, "latest");
        let created = second
            .files
            .iter()
            .find(|file| file.path == "new.txt")
            .unwrap();
        assert_eq!(created.op, PatchOp::Create);
        assert!(created.before.is_none());
        assert_eq!(created.after, "created latest");

        finish_running_patch(
            project.as_ref(),
            "run-merge",
            crate::services::service_error::RunOutcome::NeedsReview,
            None,
            None,
            &sink,
        )
        .unwrap();
        let patch = patch_get(project.as_ref(), "run-merge", &first.id).unwrap();
        assert_eq!(patch.status, PatchStatus::Pending);
        assert_eq!(patch.rev, 4);
        assert_eq!(patch.files.len(), 2);
        assert!(sink.events().iter().any(|event| matches!(
            event,
            ChangeEvent::PatchUpdated(summary)
                if summary.id == patch.id
                    && summary.rev == patch.rev
                    && summary.status == PatchStatus::Pending
        )));
        patch_discard(project.as_ref(), "run-merge", &patch.id, false, &sink).unwrap();
        assert_eq!(
            fs::read_to_string(dir.path().join("edit.txt")).unwrap(),
            "original"
        );
        assert!(!dir.path().join("new.txt").exists());
        assert!(patch
            .files
            .iter()
            .any(|file| file.path == "new.txt" && file.op == PatchOp::Create));
    }

    #[test]
    fn proposal_journal_crash_window_conflicts_until_forced_discard() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("edit.txt"), "original").unwrap();
        let (_state, project, task_id) = test_project(dir.path());
        let sink = RecordingSink::default();
        create_test_running_patch(project.as_ref(), "run-crash-window", &task_id).unwrap();
        let mut edit_count = 0;
        let patch = propose_with_edit_count(
            project.as_ref(),
            "run-crash-window",
            &task_id,
            &project.root,
            vec![PatchEdit::Write {
                path: "edit.txt".into(),
                content: "written by first call".into(),
            }],
            "first",
            None,
            &sink,
            &mut edit_count,
        )
        .unwrap();
        let journal_path = patch_journal_path(project.as_ref(), "run-crash-window", &patch.id);
        let mut journal: PatchJournal =
            serde_json::from_slice(&fs::read(&journal_path).unwrap()).unwrap();
        journal.written_files[0].sha256 = sha256(b"second call result");
        atomic_json(&journal_path, &journal).unwrap();
        recover_running_patches(dir.path(), &sink);

        let conflict = patch_discard(
            project.as_ref(),
            "run-crash-window",
            &patch.id,
            false,
            &sink,
        )
        .unwrap_err();
        assert_eq!(conflict.code, ServiceErrorCode::PatchConflict);
        assert!(conflict.message.contains("edit.txt"));
        let discarded =
            patch_discard(project.as_ref(), "run-crash-window", &patch.id, true, &sink).unwrap();
        assert_eq!(discarded.status, PatchStatus::Discarded);
        assert_eq!(fs::read(dir.path().join("edit.txt")).unwrap(), b"original");
    }

    #[test]
    fn proposal_total_caps_allow_four_calls_and_reject_the_next_total() {
        let dir = tempfile::tempdir().unwrap();
        let (_state, project, task_id) = test_project(dir.path());
        let sink = RecordingSink::default();

        create_test_running_patch(project.as_ref(), "run-total-edits", &task_id).unwrap();
        let mut edit_count = 0;
        for batch in 0..4 {
            let edits = (0..MAX_PATCH_EDITS)
                .map(|index| PatchEdit::Write {
                    path: "same.txt".into(),
                    content: format!("{batch}-{index}"),
                })
                .collect();
            propose_with_edit_count(
                project.as_ref(),
                "run-total-edits",
                &task_id,
                &project.root,
                edits,
                "edits",
                None,
                &sink,
                &mut edit_count,
            )
            .unwrap();
        }
        assert_eq!(edit_count, MAX_PATCH_TOTAL_EDITS);
        assert_eq!(
            propose_with_edit_count(
                project.as_ref(),
                "run-total-edits",
                &task_id,
                &project.root,
                vec![PatchEdit::Write {
                    path: "same.txt".into(),
                    content: "too many".into(),
                }],
                "edits",
                None,
                &sink,
                &mut edit_count,
            )
            .unwrap_err()
            .code,
            ServiceErrorCode::Validation
        );

        create_test_running_patch(project.as_ref(), "run-total-files", &task_id).unwrap();
        let mut edit_count = 0;
        for batch in 0..4 {
            let edits = (0..MAX_PATCH_FILES)
                .map(|index| PatchEdit::Write {
                    path: format!("{batch}-{index}.txt"),
                    content: "x".into(),
                })
                .collect();
            propose_with_edit_count(
                project.as_ref(),
                "run-total-files",
                &task_id,
                &project.root,
                edits,
                "files",
                None,
                &sink,
                &mut edit_count,
            )
            .unwrap();
        }
        assert_eq!(
            propose_with_edit_count(
                project.as_ref(),
                "run-total-files",
                &task_id,
                &project.root,
                vec![PatchEdit::Write {
                    path: "extra.txt".into(),
                    content: "x".into(),
                }],
                "files",
                None,
                &sink,
                &mut edit_count,
            )
            .unwrap_err()
            .code,
            ServiceErrorCode::Validation
        );

        create_test_running_patch(project.as_ref(), "run-total-bytes", &task_id).unwrap();
        let mut edit_count = 0;
        let megabyte = "x".repeat(MAX_PATCH_AFTER_BYTES);
        for index in 0..4 {
            propose_with_edit_count(
                project.as_ref(),
                "run-total-bytes",
                &task_id,
                &project.root,
                vec![PatchEdit::Write {
                    path: format!("{index}.txt"),
                    content: megabyte.clone(),
                }],
                "bytes",
                None,
                &sink,
                &mut edit_count,
            )
            .unwrap();
        }
        assert_eq!(
            propose_with_edit_count(
                project.as_ref(),
                "run-total-bytes",
                &task_id,
                &project.root,
                vec![PatchEdit::Write {
                    path: "extra.txt".into(),
                    content: "x".into(),
                }],
                "bytes",
                None,
                &sink,
                &mut edit_count,
            )
            .unwrap_err()
            .code,
            ServiceErrorCode::Validation
        );
    }

    #[test]
    fn legacy_patch_subtask_id_loads_with_empty_steps() {
        let dir = tempfile::tempdir().unwrap();
        let (_state, project, _) = test_project(dir.path());
        let patch_directory = patch_directory(project.as_ref(), "run");
        fs::create_dir_all(&patch_directory).unwrap();
        fs::write(
            patch_directory.join("1.json"),
            serde_json::to_vec(&serde_json::json!({
                "id": "patch",
                "runId": "run",
                "taskId": "task",
                "subtaskId": "legacy-subtask",
                "status": "written",
                "createdAt": 1
            }))
            .unwrap(),
        )
        .unwrap();

        let patch = patch_get(project.as_ref(), "run", "patch").unwrap();
        assert!(patch.steps.is_empty());
        assert_eq!(patch.id, "patch");
        assert_eq!(
            patch_list(project.as_ref(), "run").unwrap()[0],
            patch.summary(false)
        );
        assert!(serde_json::to_value(&patch)
            .unwrap()
            .get("subtaskId")
            .is_none());
    }

    #[test]
    fn run_round_trips_with_zero_one_and_three_numbered_patches() {
        let dir = tempfile::tempdir().unwrap();
        let (_state, project, task_id) = test_project(dir.path());

        for count in [0_usize, 1, 3] {
            let run_id = format!("roundtrip-{count}");
            let run_directory = write_test_run(dir.path(), &run_id, &task_id);
            let loaded_run: crate::services::runs::RunRecord =
                serde_json::from_slice(&fs::read(run_directory.join("run.json")).unwrap()).unwrap();
            assert_eq!(loaded_run.run_id, run_id);
            assert_eq!(
                loaded_run.task_snapshot,
                crate::services::runs::TaskSnapshot::default()
            );

            let patches_directory = run_directory.join("patches");
            fs::create_dir_all(&patches_directory).unwrap();
            for index in 1..=count {
                let patch = bare_patch(
                    &run_id,
                    &format!("patch-{count}-{index}"),
                    &task_id,
                    "round trip",
                );
                atomic_json(&patches_directory.join(format!("{index}.json")), &patch).unwrap();
            }

            let summaries = patch_list(project.as_ref(), &run_id).unwrap();
            assert_eq!(summaries.len(), count);
            for index in 1..=count {
                let id = format!("patch-{count}-{index}");
                let loaded = patch_get(project.as_ref(), &run_id, &id).unwrap();
                assert_eq!(loaded.id, id);
                assert_eq!(loaded.status, PatchStatus::Running);
                assert_eq!(
                    summaries.iter().find(|summary| summary.id == id).unwrap(),
                    &loaded.summary(false)
                );
            }
        }
    }

    #[test]
    fn legacy_patch_loads_defaults_without_rewriting() {
        let dir = tempfile::tempdir().unwrap();
        let (_state, project, _) = test_project(dir.path());
        let run_id = "run-legacy-defaults";
        let patch_id = "legacy-defaults";
        let patch_directory = patch_directory(project.as_ref(), run_id);
        fs::create_dir_all(&patch_directory).unwrap();
        let legacy = br#"{"id":"legacy-defaults","runId":"run-legacy-defaults","taskId":"patch-task","rev":2,"status":"pending","createdAt":1}"#;
        let path = patch_directory.join("1.json");
        fs::write(&path, legacy).unwrap();

        let loaded = patch_get(project.as_ref(), run_id, patch_id).unwrap();
        assert_eq!(loaded.rev, 2);
        assert_eq!(loaded.attempt, 1);
        assert_eq!(loaded.proposed_edit_count, 0);
        assert_eq!(loaded.title, "");
        assert!(loaded.files.is_empty());
        assert!(loaded.steps.is_empty());
        assert_eq!(
            patch_list(project.as_ref(), run_id).unwrap()[0],
            loaded.summary(false)
        );
        assert_eq!(fs::read(path).unwrap(), legacy);
    }

    #[test]
    fn legacy_patch_and_step_thinking_fields_load_but_are_not_serialized() {
        let dir = tempfile::tempdir().unwrap();
        let (_state, project, _) = test_project(dir.path());
        let patch_directory = patch_directory(project.as_ref(), "run-legacy-thinking");
        fs::create_dir_all(&patch_directory).unwrap();
        fs::write(
            patch_directory.join("1.json"),
            serde_json::to_vec(&serde_json::json!({
                "id": "legacy-thinking",
                "runId": "run-legacy-thinking",
                "taskId": "patch-task",
                "status": "running",
                "createdAt": 1,
                "thinking": "old patch thinking",
                "steps": [{
                    "subtaskId": "legacy-step",
                    "startedAt": 2,
                    "thinking": "old step thinking",
                    "files": []
                }]
            }))
            .unwrap(),
        )
        .unwrap();

        let loaded = patch_get(project.as_ref(), "run-legacy-thinking", "legacy-thinking").unwrap();
        assert_eq!(loaded.steps[0].subtask_id, "legacy-step");
        let saved = serde_json::to_value(loaded).unwrap();
        assert!(saved.get("thinking").is_none());
        assert!(saved["steps"][0].get("thinking").is_none());
        let loaded: Patch =
            serde_json::from_slice(&fs::read(patch_directory.join("1.json")).unwrap()).unwrap();
        assert_eq!(
            patch_list(project.as_ref(), "run-legacy-thinking").unwrap()[0],
            loaded.summary(false)
        );
    }

    #[test]
    fn patch_list_skips_large_text_and_matches_full_record_summaries() {
        let directory = tempfile::tempdir().unwrap();
        let (_state, project, task_id) = test_project(directory.path());
        let run_id = "patch-list-large";
        let patch_directory = patch_directory(project.as_ref(), run_id);
        fs::create_dir_all(&patch_directory).unwrap();

        let mut patch = bare_patch(run_id, "large-patch", &task_id, "large");
        patch.status = PatchStatus::Pending;
        let large_text = "x".repeat(4 * 1024 * 1024);
        patch.files.push(PatchFile {
            path: "large.txt".into(),
            op: PatchOp::Create,
            base_sha256: None,
            before: None,
            after: large_text,
        });
        atomic_json(&patch_directory.join("1.json"), &patch).unwrap();
        fs::write(
            patch_journal_path(project.as_ref(), run_id, &patch.id),
            "{}",
        )
        .unwrap();

        let summaries = patch_list(project.as_ref(), run_id).unwrap();
        assert_eq!(summaries, [patch.summary(true)]);
        assert_eq!(
            summaries[0],
            patch_get(project.as_ref(), run_id, &patch.id)
                .unwrap()
                .summary(true)
        );
    }

    #[test]
    fn patch_list_accepts_create_modify_legacy_and_empty_file_shapes() {
        let directory = tempfile::tempdir().unwrap();
        let (_state, project, task_id) = test_project(directory.path());
        let run_id = "patch-list-shapes";
        let patch_directory = patch_directory(project.as_ref(), run_id);
        fs::create_dir_all(&patch_directory).unwrap();

        let records = [
            serde_json::json!({
                "id": "create-only",
                "runId": run_id,
                "taskId": task_id,
                "status": "applied",
                "createdAt": 1,
                "files": [{
                    "path": "create.txt",
                    "op": "create",
                    "after": "created"
                }]
            }),
            serde_json::json!({
                "id": "modify",
                "runId": run_id,
                "taskId": task_id,
                "status": "applied",
                "createdAt": 2,
                "files": [{
                    "path": "modify.txt",
                    "op": "modify",
                    "baseSha256": sha256(b"before"),
                    "before": "before",
                    "after": "after"
                }]
            }),
            serde_json::json!({
                "id": "legacy",
                "runId": run_id,
                "taskId": task_id,
                "status": "applied",
                "createdAt": 3
            }),
            serde_json::json!({
                "id": "no-files",
                "runId": run_id,
                "taskId": task_id,
                "status": "applied",
                "createdAt": 4,
                "files": []
            }),
        ];
        for (index, record) in records.iter().enumerate() {
            fs::write(
                patch_directory.join(format!("{}.json", index + 1)),
                serde_json::to_vec(record).unwrap(),
            )
            .unwrap();
        }

        let summaries = patch_list(project.as_ref(), run_id).unwrap();
        assert_eq!(summaries.len(), records.len());
        for id in ["create-only", "modify", "legacy", "no-files"] {
            let summary = summaries
                .iter()
                .find(|summary| summary.id == id)
                .unwrap_or_else(|| panic!("missing summary for {id}"));
            let full = patch_get(project.as_ref(), run_id, id).unwrap();
            assert_eq!(*summary, full.summary(false), "{id}");
        }
    }

    #[test]
    #[ignore]
    fn patch_list_benchmark_100_records_4mib() {
        // -----------------------------------------------------------------
        // Fixture: 100 patch records, each with ~4 MiB of `after` text.
        // Fixture creation is intentionally excluded from all timings.
        // -----------------------------------------------------------------
        let directory = tempfile::tempdir().unwrap();
        let (_state, project, task_id) = test_project(directory.path());
        let run_id = "patch-list-bench";
        let patch_directory_path = patch_directory(project.as_ref(), run_id);
        fs::create_dir_all(&patch_directory_path).unwrap();

        let large_text = "x".repeat(4 * 1024 * 1024);
        for index in 1..=100u64 {
            let mut patch = bare_patch(run_id, &format!("bench-patch-{index}"), &task_id, "bench");
            patch.status = PatchStatus::Pending;
            patch.created_at = index;
            patch.files.push(PatchFile {
                path: "large.txt".into(),
                op: PatchOp::Create,
                base_sha256: None,
                before: None,
                after: large_text.clone(),
            });
            atomic_json(&patch_directory_path.join(format!("{index}.json")), &patch).unwrap();
        }

        println!("--- patch_list benchmark (debug build) ---");

        // (a) Old path: full Patch deserialization via patch_records
        let mut old_times = Vec::with_capacity(3);
        for _ in 0..3 {
            let t = std::time::Instant::now();
            let records = patch_records(project.as_ref(), run_id).unwrap();
            old_times.push(t.elapsed());
            assert_eq!(records.len(), 100);
        }
        for (i, d) in old_times.iter().enumerate() {
            println!(
                "  (a) patch_records  run {}: {:.2} ms",
                i + 1,
                d.as_secs_f64() * 1000.0
            );
        }

        // (b) Current light path: patch_list with PatchListRecord / IgnoredPatchText
        let mut new_times = Vec::with_capacity(3);
        for _ in 0..3 {
            let t = std::time::Instant::now();
            let summaries = patch_list(project.as_ref(), run_id).unwrap();
            new_times.push(t.elapsed());
            assert_eq!(summaries.len(), 100);
        }
        for (i, d) in new_times.iter().enumerate() {
            println!(
                "  (b) patch_list     run {}: {:.2} ms",
                i + 1,
                d.as_secs_f64() * 1000.0
            );
        }

        let old_avg = old_times.iter().map(|d| d.as_secs_f64()).sum::<f64>() / 3.0 * 1000.0;
        let new_avg = new_times.iter().map(|d| d.as_secs_f64()).sum::<f64>() / 3.0 * 1000.0;
        println!("  avg (a): {old_avg:.2} ms  avg (b): {new_avg:.2} ms");
    }

    #[test]
    fn older_patch_summaries_default_journaled_to_false() {
        let summary: PatchSummary = serde_json::from_value(serde_json::json!({
            "id": "patch",
            "runId": "run",
            "taskId": "task",
            "rev": 1,
            "title": "",
            "status": "pending",
            "createdAt": 1
        }))
        .unwrap();
        assert!(!summary.journaled);
    }

    #[test]
    fn patch_without_title_or_files_round_trips() {
        let patch = bare_patch("run-empty-record", "empty-record", "patch-task", "");
        let encoded = serde_json::to_value(&patch).unwrap();
        let decoded: Patch = serde_json::from_value(encoded.clone()).unwrap();

        assert!(decoded.title.is_empty());
        assert!(decoded.files.is_empty());
        assert_eq!(serde_json::to_value(decoded).unwrap(), encoded);
    }

    #[test]
    fn patch_input_rejects_unknown_fields() {
        let valid: PatchInput = serde_json::from_value(serde_json::json!({
            "kind": "feedback",
            "text": "feedback",
            "taskRev": 1,
            "taskHash": "hash"
        }))
        .unwrap();
        assert!(valid.attachments.is_empty());

        let input = serde_json::json!({
            "kind": "task",
            "text": "task input",
            "taskRev": 1,
            "taskHash": "hash",
            "attachments": [],
            "unexpected": true
        });
        assert!(serde_json::from_value::<PatchInput>(input).is_err());
    }

    #[test]
    fn new_patch_statuses_serialize_as_lowercase_values() {
        assert_eq!(
            serde_json::to_string(&PatchStatus::Running).unwrap(),
            "\"running\""
        );
        assert_eq!(
            serde_json::to_string(&PatchStatus::Failed).unwrap(),
            "\"failed\""
        );
    }

    #[test]
    fn propose_validates_match_counts_limits_and_preserves_workspace() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("one.txt"), "one one").unwrap();
        let (_state, project, task_id) = test_project(dir.path());
        let sink = RecordingSink::default();

        let zero = propose(
            project.as_ref(),
            "run-1",
            &task_id,
            &project.root,
            vec![PatchEdit::Replace {
                path: "one.txt".into(),
                search: "missing".into(),
                replace: "x".into(),
            }],
            "zero",
            None,
            &sink,
        )
        .unwrap_err();
        assert_eq!(zero.code, ServiceErrorCode::Validation);
        assert!(zero.message.contains("0 times"));

        let two = propose(
            project.as_ref(),
            "run-1",
            &task_id,
            &project.root,
            vec![PatchEdit::Replace {
                path: "one.txt".into(),
                search: "one".into(),
                replace: "x".into(),
            }],
            "two",
            None,
            &sink,
        )
        .unwrap_err();
        assert_eq!(two.code, ServiceErrorCode::Validation);
        assert!(two.message.contains("2 times"));

        let too_many = vec![
            PatchEdit::Write {
                path: "many.txt".into(),
                content: "x".into(),
            };
            51
        ];
        assert_eq!(
            propose(
                project.as_ref(),
                "run-1",
                &task_id,
                &project.root,
                too_many,
                "many",
                None,
                &sink,
            )
            .unwrap_err()
            .code,
            ServiceErrorCode::Validation
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("one.txt")).unwrap(),
            "one one"
        );
        assert!(!dir.path().join("many.txt").exists());
    }

    #[test]
    fn propose_enforces_distinct_file_and_after_size_limits() {
        let dir = tempfile::tempdir().unwrap();
        let (_state, project, task_id) = test_project(dir.path());
        let sink = RecordingSink::default();
        let edits = (0..21)
            .map(|index| PatchEdit::Write {
                path: format!("file-{index}.txt"),
                content: "x".into(),
            })
            .collect();
        assert_eq!(
            propose(
                project.as_ref(),
                "run-limit",
                &task_id,
                &project.root,
                edits,
                "distinct",
                None,
                &sink,
            )
            .unwrap_err()
            .code,
            ServiceErrorCode::Validation
        );

        let result = propose(
            project.as_ref(),
            "run-limit",
            &task_id,
            &project.root,
            vec![PatchEdit::Write {
                path: "large.txt".into(),
                content: "x".repeat(MAX_PATCH_AFTER_BYTES + 1),
            }],
            "large",
            None,
            &sink,
        )
        .unwrap_err();
        assert_eq!(result.code, ServiceErrorCode::Validation);
        assert!(!dir.path().join("large.txt").exists());
    }

    #[test]
    fn propose_write_then_replace_stages_new_path() {
        let dir = tempfile::tempdir().unwrap();
        let (_state, project, task_id) = test_project(dir.path());
        let patch = propose(
            project.as_ref(),
            "run-stage",
            &task_id,
            &project.root,
            vec![
                PatchEdit::Write {
                    path: "a/b/c.txt".into(),
                    content: "before".into(),
                },
                PatchEdit::Replace {
                    path: "a/b/c.txt".into(),
                    search: "before".into(),
                    replace: "after".into(),
                },
            ],
            "staged",
            None,
            &RecordingSink::default(),
        )
        .unwrap();
        assert_eq!(patch.files[0].after, "after");
        patch_apply(
            project.as_ref(),
            "run-stage",
            &patch.id,
            &RecordingSink::default(),
        )
        .unwrap();
        assert_eq!(
            fs::read_to_string(dir.path().join("a/b/c.txt")).unwrap(),
            "after"
        );
    }

    #[test]
    fn propose_replace_rejects_path_not_on_disk_or_staged() {
        let dir = tempfile::tempdir().unwrap();
        let (_state, project, task_id) = test_project(dir.path());
        let error = propose(
            project.as_ref(),
            "run-missing",
            &task_id,
            &project.root,
            vec![PatchEdit::Replace {
                path: "missing.txt".into(),
                search: "x".into(),
                replace: "y".into(),
            }],
            "missing",
            None,
            &RecordingSink::default(),
        )
        .unwrap_err();
        assert!(error.message.contains("Replace file must exist"));
    }

    #[test]
    fn propose_creates_nested_parent_directories() {
        let dir = tempfile::tempdir().unwrap();
        let (_state, project, task_id) = test_project(dir.path());
        let patch = propose(
            project.as_ref(),
            "run-nested",
            &task_id,
            &project.root,
            vec![PatchEdit::Write {
                path: "a/b/c.txt".into(),
                content: "nested".into(),
            }],
            "nested",
            None,
            &RecordingSink::default(),
        )
        .unwrap();
        patch_apply(
            project.as_ref(),
            "run-nested",
            &patch.id,
            &RecordingSink::default(),
        )
        .unwrap();
        assert_eq!(
            fs::read_to_string(dir.path().join("a/b/c.txt")).unwrap(),
            "nested"
        );
    }

    #[test]
    fn propose_writes_an_existing_empty_file() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("empty.txt"), b"").unwrap();
        let (_state, project, task_id) = test_project(dir.path());
        let sink = RecordingSink::default();
        let patch = propose(
            project.as_ref(),
            "run-empty",
            &task_id,
            &project.root,
            vec![PatchEdit::Write {
                path: "empty.txt".into(),
                content: "written".into(),
            }],
            "empty target",
            None,
            &sink,
        )
        .unwrap();
        assert_eq!(fs::read(dir.path().join("empty.txt")).unwrap(), b"written");
        let journal: PatchJournal = serde_json::from_slice(
            &fs::read(patch_journal_path(project.as_ref(), "run-empty", &patch.id)).unwrap(),
        )
        .unwrap();
        assert!(journal.created_files.is_empty());
        assert!(journal.overwritten_empty_files.is_empty());
        assert_eq!(journal.edited_files[0].original_sha256, sha256(b""));
    }

    #[test]
    fn create_over_empty_target_is_journaled_and_written() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("empty.txt"), b"").unwrap();
        let (_state, project, task_id) = test_project(dir.path());
        let patch = Patch {
            id: "empty-create".into(),
            run_id: "run-empty-create".into(),
            task_id: Some(task_id),
            rev: 1,
            attempt: 1,
            input: None,
            result: None,
            finished_at: None,
            title: "empty create".into(),
            summary: None,
            status: PatchStatus::Pending,
            created_at: now_ms(),
            applied_at: None,
            files: vec![PatchFile {
                path: "empty.txt".into(),
                op: PatchOp::Create,
                base_sha256: None,
                before: None,
                after: "written".into(),
            }],
            steps: Vec::new(),
            proposed_edit_count: 0,
        };

        write_patch_files(project.as_ref(), "run-empty-create", &patch).unwrap();
        assert_eq!(fs::read(dir.path().join("empty.txt")).unwrap(), b"written");
        let journal: PatchJournal = serde_json::from_slice(
            &fs::read(patch_journal_path(
                project.as_ref(),
                "run-empty-create",
                &patch.id,
            ))
            .unwrap(),
        )
        .unwrap();
        assert_eq!(journal.overwritten_empty_files, ["empty.txt"]);
        assert!(journal.created_files.is_empty());
    }

    #[test]
    fn preflight_checks_modify_base_hash() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("edit.txt"), "before").unwrap();
        let (_state, project, task_id) = test_project(dir.path());
        let mut patch = Patch {
            id: "edit-hash".into(),
            run_id: "run-edit-hash".into(),
            task_id: Some(task_id),
            rev: 1,
            attempt: 1,
            input: None,
            result: None,
            finished_at: None,
            title: "edit hash".into(),
            summary: None,
            status: PatchStatus::Pending,
            created_at: now_ms(),
            applied_at: None,
            files: vec![PatchFile {
                path: "edit.txt".into(),
                op: PatchOp::Modify,
                base_sha256: Some(sha256(b"before")),
                before: Some("before".into()),
                after: "after".into(),
            }],
            steps: Vec::new(),
            proposed_edit_count: 0,
        };
        assert!(preflight_patch(project.as_ref(), &patch).is_ok());

        patch.files[0].base_sha256 = Some(sha256(b"stale"));
        let error = preflight_patch(project.as_ref(), &patch).unwrap_err();
        assert_eq!(error.code, ServiceErrorCode::PatchConflict);
        assert!(error.message.contains("base hash mismatch"));
        assert_eq!(
            fs::read_to_string(dir.path().join("edit.txt")).unwrap(),
            "before"
        );
    }

    #[test]
    fn patch_propose_journal_records_dirs_snapshots_and_written_hashes() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("edit.txt"), b"before").unwrap();
        let (_state, project, task_id) = test_project(dir.path());
        let sink = RecordingSink::default();
        let patch = propose(
            project.as_ref(),
            "run-journal",
            &task_id,
            &project.root,
            vec![
                PatchEdit::Write {
                    path: "a/b/new.txt".into(),
                    content: "created".into(),
                },
                PatchEdit::Write {
                    path: "edit.txt".into(),
                    content: "after".into(),
                },
            ],
            "journal",
            None,
            &sink,
        )
        .unwrap();

        assert_eq!(patch.status, PatchStatus::Pending);
        assert_eq!(patch.rev, 3);
        let journal_path = patch_journal_path(project.as_ref(), "run-journal", &patch.id);
        let journal: PatchJournal =
            serde_json::from_slice(&fs::read(&journal_path).unwrap()).unwrap();
        assert_eq!(journal.schema_version, PATCH_JOURNAL_SCHEMA_VERSION);
        assert_eq!(journal.created_directories, ["a", "a/b"]);
        assert_eq!(journal.created_files, ["a/b/new.txt"]);
        assert_eq!(journal.overwritten_empty_files, Vec::<String>::new());
        assert_eq!(journal.edited_files.len(), 1);
        assert_eq!(journal.edited_files[0].path, "edit.txt");
        assert_eq!(journal.edited_files[0].original_sha256, sha256(b"before"));
        let snapshot_path = patch_snapshot_path(
            project.as_ref(),
            "run-journal",
            &journal.edited_files[0].snapshot,
        );
        assert_eq!(fs::read(&snapshot_path).unwrap(), b"before");
        assert_eq!(
            journal
                .written_files
                .iter()
                .map(|file| (file.path.as_str(), file.sha256.as_str()))
                .collect::<Vec<_>>(),
            vec![
                ("a/b/new.txt", sha256(b"created").as_str()),
                ("edit.txt", sha256(b"after").as_str())
            ]
        );
        let applied = patch_apply(project.as_ref(), "run-journal", &patch.id, &sink).unwrap();
        assert_eq!(applied.status, PatchStatus::Applied);
        assert_eq!(applied.rev, 4);
        assert!(sink.events().iter().any(|event| matches!(
            event,
            ChangeEvent::PatchUpdated(summary)
                if summary.id == applied.id
                    && summary.rev == applied.rev
                    && summary.status == PatchStatus::Applied
        )));
        assert!(!journal_path.exists());
        assert!(!snapshot_path.exists());
    }

    #[test]
    fn legacy_patch_without_rev_loads_but_cannot_be_kept() {
        let dir = tempfile::tempdir().unwrap();
        let (_state, project, task_id) = test_project(dir.path());
        let patch = Patch {
            id: "legacy-patch".into(),
            run_id: "run-legacy".into(),
            task_id: Some(task_id),
            rev: 1,
            attempt: 1,
            input: None,
            result: None,
            finished_at: None,
            title: "legacy".into(),
            summary: None,
            status: PatchStatus::Pending,
            created_at: now_ms(),
            applied_at: None,
            files: vec![PatchFile {
                path: "legacy.txt".into(),
                op: PatchOp::Create,
                base_sha256: None,
                before: None,
                after: "legacy".into(),
            }],
            steps: Vec::new(),
            proposed_edit_count: 0,
        };
        let record_path = patch_directory(project.as_ref(), "run-legacy").join("1.json");
        fs::create_dir_all(record_path.parent().unwrap()).unwrap();
        let mut old_record = serde_json::to_value(&patch).unwrap();
        old_record.as_object_mut().unwrap().remove("rev");
        fs::write(&record_path, serde_json::to_vec(&old_record).unwrap()).unwrap();

        let loaded = patch_get(project.as_ref(), "run-legacy", &patch.id).unwrap();
        assert_eq!(loaded.rev, 1);
        let error = patch_apply(
            project.as_ref(),
            "run-legacy",
            &patch.id,
            &RecordingSink::default(),
        )
        .unwrap_err();
        assert_eq!(error.code, ServiceErrorCode::Corrupt);
        assert_eq!(
            patch_get(project.as_ref(), "run-legacy", &patch.id)
                .unwrap()
                .status,
            PatchStatus::Pending
        );
        assert!(!dir.path().join("legacy.txt").exists());
        let discarded = patch_discard(
            project.as_ref(),
            "run-legacy",
            &patch.id,
            false,
            &RecordingSink::default(),
        )
        .unwrap();
        assert_eq!(discarded.status, PatchStatus::Discarded);
        assert_eq!(
            patch_discard(
                project.as_ref(),
                "run-legacy",
                &patch.id,
                false,
                &RecordingSink::default(),
            )
            .unwrap_err()
            .code,
            ServiceErrorCode::InvalidTransition
        );
    }

    #[test]
    fn patch_discard_restores_edits_and_removes_created_files_and_directories() {
        use std::io::{Read, Seek, SeekFrom};

        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("edited.txt"), b"before").unwrap();
        fs::write(dir.path().join("empty.txt"), b"").unwrap();
        let (_state, project, task_id) = test_project(dir.path());
        let sink = RecordingSink::default();
        let patch = propose(
            project.as_ref(),
            "run-discard-journal",
            &task_id,
            &project.root,
            vec![
                PatchEdit::Write {
                    path: "edited.txt".into(),
                    content: "after".into(),
                },
                PatchEdit::Write {
                    path: "new/child/created.txt".into(),
                    content: "created".into(),
                },
                PatchEdit::Write {
                    path: "empty.txt".into(),
                    content: "written over empty".into(),
                },
            ],
            "revert",
            None,
            &sink,
        )
        .unwrap();
        let journal = patch_journal_path(project.as_ref(), "run-discard-journal", &patch.id);
        let journal_data: PatchJournal =
            serde_json::from_slice(&fs::read(&journal).unwrap()).unwrap();
        let snapshot = patch_snapshot_path(
            project.as_ref(),
            "run-discard-journal",
            &journal_data.edited_files[0].snapshot,
        );
        let mut edited_handle = fs::File::open(dir.path().join("edited.txt")).unwrap();
        let mut empty_handle = fs::File::open(dir.path().join("empty.txt")).unwrap();
        assert_eq!(
            fs::read_to_string(dir.path().join("edited.txt")).unwrap(),
            "after"
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("new/child/created.txt")).unwrap(),
            "created"
        );

        let discarded = patch_discard(
            project.as_ref(),
            "run-discard-journal",
            &patch.id,
            false,
            &sink,
        )
        .unwrap();
        assert_eq!(discarded.status, PatchStatus::Discarded);
        assert_eq!(discarded.rev, 4);
        assert!(sink.events().iter().any(|event| matches!(
            event,
            ChangeEvent::PatchUpdated(summary)
                if summary.id == discarded.id
                    && summary.rev == discarded.rev
                    && summary.status == PatchStatus::Discarded
        )));
        assert_eq!(fs::read(dir.path().join("edited.txt")).unwrap(), b"before");
        edited_handle.seek(SeekFrom::Start(0)).unwrap();
        let mut restored_edited = Vec::new();
        edited_handle.read_to_end(&mut restored_edited).unwrap();
        assert_eq!(restored_edited, b"before");
        let mut restored_empty = Vec::new();
        empty_handle.read_to_end(&mut restored_empty).unwrap();
        assert!(restored_empty.is_empty());
        assert!(dir.path().join("empty.txt").exists());
        assert!(!dir.path().join("new/child/created.txt").exists());
        assert!(!dir.path().join("new/child").exists());
        assert!(!dir.path().join("new").exists());
        assert!(!journal.exists());
        assert!(!snapshot.exists());
    }

    #[test]
    fn patch_discard_conflicts_on_external_changes_and_force_reverts_them() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("edited.txt"), b"before").unwrap();
        let (_state, project, task_id) = test_project(dir.path());
        let sink = RecordingSink::default();
        let patch = propose(
            project.as_ref(),
            "run-force-discard",
            &task_id,
            &project.root,
            vec![
                PatchEdit::Write {
                    path: "edited.txt".into(),
                    content: "written".into(),
                },
                PatchEdit::Write {
                    path: "created.txt".into(),
                    content: "created".into(),
                },
            ],
            "force discard",
            None,
            &sink,
        )
        .unwrap();
        fs::write(dir.path().join("edited.txt"), b"user change").unwrap();

        let conflict = patch_discard(
            project.as_ref(),
            "run-force-discard",
            &patch.id,
            false,
            &sink,
        )
        .unwrap_err();
        assert_eq!(conflict.code, ServiceErrorCode::PatchConflict);
        assert!(conflict.message.contains("edited.txt"));
        assert_eq!(
            fs::read(dir.path().join("edited.txt")).unwrap(),
            b"user change"
        );
        assert_eq!(
            fs::read(dir.path().join("created.txt")).unwrap(),
            b"created"
        );
        assert_eq!(
            patch_get(project.as_ref(), "run-force-discard", &patch.id)
                .unwrap()
                .status,
            PatchStatus::Pending
        );

        let discarded = patch_discard(
            project.as_ref(),
            "run-force-discard",
            &patch.id,
            true,
            &sink,
        )
        .unwrap();
        assert_eq!(discarded.status, PatchStatus::Discarded);
        assert_eq!(fs::read(dir.path().join("edited.txt")).unwrap(), b"before");
        assert!(!dir.path().join("created.txt").exists());
    }

    #[test]
    fn patch_discard_force_recovers_a_partial_restore() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("edited.txt"), b"before").unwrap();
        let (_state, project, task_id) = test_project(dir.path());
        let patch = propose(
            project.as_ref(),
            "run-partial-restore",
            &task_id,
            &project.root,
            vec![PatchEdit::Write {
                path: "edited.txt".into(),
                content: "after".into(),
            }],
            "partial restore",
            None,
            &RecordingSink::default(),
        )
        .unwrap();
        let journal_path = patch_journal_path(project.as_ref(), "run-partial-restore", &patch.id);
        let journal: PatchJournal =
            serde_json::from_slice(&fs::read(&journal_path).unwrap()).unwrap();
        let snapshot = patch_snapshot_path(
            project.as_ref(),
            "run-partial-restore",
            &journal.edited_files[0].snapshot,
        );
        let interrupt_after_prefix = |target: &Path, bytes: &[u8]| -> io::Result<()> {
            fs::write(target, &bytes[..bytes.len() / 2])?;
            Err(io::Error::new(
                io::ErrorKind::Other,
                "simulated interrupted restore",
            ))
        };
        let interrupted = patch_discard_with_writer(
            project.as_ref(),
            "run-partial-restore",
            &patch.id,
            false,
            &RecordingSink::default(),
            &interrupt_after_prefix,
        )
        .unwrap_err();
        assert_eq!(interrupted.code, ServiceErrorCode::Io);
        let partial = fs::read(dir.path().join("edited.txt")).unwrap();
        assert_ne!(sha256(&partial), journal.written_files[0].sha256);
        assert_ne!(sha256(&partial), journal.edited_files[0].original_sha256);
        assert!(snapshot.exists());

        let conflict = patch_discard(
            project.as_ref(),
            "run-partial-restore",
            &patch.id,
            false,
            &RecordingSink::default(),
        )
        .unwrap_err();
        assert_eq!(conflict.code, ServiceErrorCode::PatchConflict);
        assert!(conflict.message.contains("edited.txt"));
        assert!(snapshot.exists());
        assert_eq!(fs::read(dir.path().join("edited.txt")).unwrap(), partial);

        let discarded = patch_discard(
            project.as_ref(),
            "run-partial-restore",
            &patch.id,
            true,
            &RecordingSink::default(),
        )
        .unwrap();
        assert_eq!(discarded.status, PatchStatus::Discarded);
        assert_eq!(fs::read(dir.path().join("edited.txt")).unwrap(), b"before");
        assert!(!snapshot.exists());
        assert!(!journal_path.exists());
    }

    #[test]
    fn patch_discard_skips_created_file_deleted_by_user() {
        let dir = tempfile::tempdir().unwrap();
        let (_state, project, task_id) = test_project(dir.path());
        let patch = propose(
            project.as_ref(),
            "run-deleted-create",
            &task_id,
            &project.root,
            vec![PatchEdit::Write {
                path: "created.txt".into(),
                content: "created".into(),
            }],
            "deleted create",
            None,
            &RecordingSink::default(),
        )
        .unwrap();
        fs::remove_file(dir.path().join("created.txt")).unwrap();

        let discarded = patch_discard(
            project.as_ref(),
            "run-deleted-create",
            &patch.id,
            false,
            &RecordingSink::default(),
        )
        .unwrap();
        assert_eq!(discarded.status, PatchStatus::Discarded);
        assert!(!dir.path().join("created.txt").exists());
    }

    #[test]
    fn patch_discard_leaves_non_empty_created_directories() {
        let dir = tempfile::tempdir().unwrap();
        let (_state, project, task_id) = test_project(dir.path());
        let patch = propose(
            project.as_ref(),
            "run-nonempty-dir",
            &task_id,
            &project.root,
            vec![PatchEdit::Write {
                path: "tree/child/created.txt".into(),
                content: "created".into(),
            }],
            "directory cleanup",
            None,
            &RecordingSink::default(),
        )
        .unwrap();
        fs::write(dir.path().join("tree/child/user.txt"), b"user").unwrap();

        let discarded = patch_discard(
            project.as_ref(),
            "run-nonempty-dir",
            &patch.id,
            false,
            &RecordingSink::default(),
        )
        .unwrap();
        assert_eq!(discarded.status, PatchStatus::Discarded);
        assert!(!dir.path().join("tree/child/created.txt").exists());
        assert_eq!(
            fs::read(dir.path().join("tree/child/user.txt")).unwrap(),
            b"user"
        );
        assert!(dir.path().join("tree/child").is_dir());
    }

    #[test]
    fn patch_discard_resumes_after_an_interrupted_revert() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("first.txt"), b"first before").unwrap();
        fs::write(dir.path().join("second.txt"), b"second before").unwrap();
        let (_state, project, task_id) = test_project(dir.path());
        let patch = propose(
            project.as_ref(),
            "run-resume-discard",
            &task_id,
            &project.root,
            vec![
                PatchEdit::Write {
                    path: "first.txt".into(),
                    content: "first after".into(),
                },
                PatchEdit::Write {
                    path: "second.txt".into(),
                    content: "second after".into(),
                },
            ],
            "resume discard",
            None,
            &RecordingSink::default(),
        )
        .unwrap();

        fs::write(dir.path().join("first.txt"), b"first before").unwrap();
        let discarded = patch_discard(
            project.as_ref(),
            "run-resume-discard",
            &patch.id,
            false,
            &RecordingSink::default(),
        )
        .unwrap();
        assert_eq!(discarded.status, PatchStatus::Discarded);
        assert_eq!(
            fs::read(dir.path().join("first.txt")).unwrap(),
            b"first before"
        );
        assert_eq!(
            fs::read(dir.path().join("second.txt")).unwrap(),
            b"second before"
        );
    }

    #[cfg(windows)]
    #[test]
    fn patch_discard_resumes_after_midway_io_failure() {
        use std::os::windows::fs::OpenOptionsExt;

        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.txt"), b"a before").unwrap();
        fs::write(dir.path().join("b.txt"), b"b before").unwrap();
        let (_state, project, task_id) = test_project(dir.path());
        let sink = RecordingSink::default();
        let patch = propose(
            project.as_ref(),
            "run-midway-revert",
            &task_id,
            &project.root,
            vec![
                PatchEdit::Write {
                    path: "a.txt".into(),
                    content: "a after".into(),
                },
                PatchEdit::Write {
                    path: "b.txt".into(),
                    content: "b after".into(),
                },
            ],
            "midway revert",
            None,
            &sink,
        )
        .unwrap();
        let locked = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(dir.path().join("b.txt"))
            .unwrap();

        let error = patch_discard(
            project.as_ref(),
            "run-midway-revert",
            &patch.id,
            false,
            &sink,
        )
        .unwrap_err();
        assert_eq!(error.code, ServiceErrorCode::Io);
        assert!(error.message.contains("a.txt"));
        assert_eq!(fs::read(dir.path().join("a.txt")).unwrap(), b"a before");
        assert_eq!(fs::read(dir.path().join("b.txt")).unwrap(), b"b after");
        assert_eq!(
            patch_get(project.as_ref(), "run-midway-revert", &patch.id)
                .unwrap()
                .status,
            PatchStatus::Pending
        );
        assert!(patch_journal_path(project.as_ref(), "run-midway-revert", &patch.id).exists());

        drop(locked);
        let discarded = patch_discard(
            project.as_ref(),
            "run-midway-revert",
            &patch.id,
            false,
            &sink,
        )
        .unwrap();
        assert_eq!(discarded.status, PatchStatus::Discarded);
        assert_eq!(fs::read(dir.path().join("b.txt")).unwrap(), b"b before");
    }

    #[test]
    fn patch_discard_rejects_unknown_journal_schema_without_changes() {
        let dir = tempfile::tempdir().unwrap();
        let (_state, project, task_id) = test_project(dir.path());
        let patch = propose(
            project.as_ref(),
            "run-unknown-schema",
            &task_id,
            &project.root,
            vec![PatchEdit::Write {
                path: "created.txt".into(),
                content: "created".into(),
            }],
            "unknown schema",
            None,
            &RecordingSink::default(),
        )
        .unwrap();
        let journal_path = patch_journal_path(project.as_ref(), "run-unknown-schema", &patch.id);
        let mut journal: serde_json::Value =
            serde_json::from_slice(&fs::read(&journal_path).unwrap()).unwrap();
        journal["schemaVersion"] = serde_json::json!(999);
        atomic_json(&journal_path, &journal).unwrap();

        let error = patch_discard(
            project.as_ref(),
            "run-unknown-schema",
            &patch.id,
            false,
            &RecordingSink::default(),
        )
        .unwrap_err();
        assert_eq!(error.code, ServiceErrorCode::Corrupt);
        assert_eq!(
            fs::read(dir.path().join("created.txt")).unwrap(),
            b"created"
        );
        assert_eq!(
            patch_get(project.as_ref(), "run-unknown-schema", &patch.id)
                .unwrap()
                .status,
            PatchStatus::Pending
        );
        assert!(journal_path.exists());
    }

    #[test]
    fn patch_discard_reads_legacy_journal_without_schema_version() {
        let dir = tempfile::tempdir().unwrap();
        let (_state, project, task_id) = test_project(dir.path());
        let patch = propose(
            project.as_ref(),
            "run-legacy-journal",
            &task_id,
            &project.root,
            vec![PatchEdit::Write {
                path: "created.txt".into(),
                content: "created".into(),
            }],
            "legacy journal",
            None,
            &RecordingSink::default(),
        )
        .unwrap();
        let journal_path = patch_journal_path(project.as_ref(), "run-legacy-journal", &patch.id);
        let mut journal: serde_json::Value =
            serde_json::from_slice(&fs::read(&journal_path).unwrap()).unwrap();
        journal.as_object_mut().unwrap().remove("schemaVersion");
        atomic_json(&journal_path, &journal).unwrap();

        let discarded = patch_discard(
            project.as_ref(),
            "run-legacy-journal",
            &patch.id,
            false,
            &RecordingSink::default(),
        )
        .unwrap();
        assert_eq!(discarded.status, PatchStatus::Discarded);
        assert!(!dir.path().join("created.txt").exists());
        assert!(!journal_path.exists());
    }

    #[test]
    fn run_delete_is_blocked_by_pending_journal_and_allowed_after_keep() {
        let dir = tempfile::tempdir().unwrap();
        let sink = RecordingSink::default();
        let state = ProjectState::default();
        state.open(dir.path(), sink.clone()).unwrap();
        let project = state.services().unwrap();
        let mut task = crate::types::task::TaskItem::new("run patch");
        task.id = "run-patch-task".into();
        let task = project.tasks.create(task).unwrap();
        let run_directory = write_test_run(dir.path(), "run-patch-protected", &task.id);
        let patch = propose(
            project.as_ref(),
            "run-patch-protected",
            &task.id,
            &run_directory,
            vec![PatchEdit::Write {
                path: "created.txt".into(),
                content: "created".into(),
            }],
            "protected run",
            None,
            &sink,
        )
        .unwrap();
        mark_patch_failed(project.as_ref(), "run-patch-protected", &patch.id);
        let manager = crate::services::runs::RunManager::default();
        let error = manager
            .run_delete(
                &state,
                "run-patch-protected",
                std::sync::Arc::new(sink.clone()),
            )
            .unwrap_err();
        assert_eq!(error.code, ServiceErrorCode::PatchConflict);
        assert!(error.message.contains(&patch.id));
        assert!(run_directory.exists());

        patch_apply(project.as_ref(), "run-patch-protected", &patch.id, &sink).unwrap();
        fs::create_dir_all(run_directory.join("patches")).unwrap();
        fs::write(
            run_directory.join("patches/1.thinking.jsonl"),
            "thinking sidecar",
        )
        .unwrap();
        manager
            .run_delete(&state, "run-patch-protected", std::sync::Arc::new(sink))
            .unwrap();
        assert!(!run_directory.exists());
    }

    #[test]
    fn task_delete_is_blocked_by_pending_journal_and_allowed_after_discard() {
        let dir = tempfile::tempdir().unwrap();
        let sink = RecordingSink::default();
        let state = ProjectState::default();
        state.open(dir.path(), sink.clone()).unwrap();
        let project = state.services().unwrap();
        let mut task = crate::types::task::TaskItem::new("task patch");
        task.id = "task-patch-task".into();
        let task = project.tasks.create(task).unwrap();
        let run_directory = write_test_run(dir.path(), "run-task-protected", &task.id);
        let patch = propose(
            project.as_ref(),
            "run-task-protected",
            &task.id,
            &run_directory,
            vec![PatchEdit::Write {
                path: "created.txt".into(),
                content: "created".into(),
            }],
            "protected task",
            None,
            &sink,
        )
        .unwrap();
        mark_patch_failed(project.as_ref(), "run-task-protected", &patch.id);
        let error = project.tasks.delete(&task.id).unwrap_err();
        assert_eq!(error.code, ServiceErrorCode::PatchConflict);
        assert!(error.message.contains(&patch.id));
        assert!(project.tasks.get(&task.id).is_ok());
        assert!(run_directory.exists());

        patch_discard(
            project.as_ref(),
            "run-task-protected",
            &patch.id,
            false,
            &sink,
        )
        .unwrap();
        fs::create_dir_all(run_directory.join("patches")).unwrap();
        fs::write(
            run_directory.join("patches/1.thinking.jsonl"),
            "thinking sidecar",
        )
        .unwrap();
        project.tasks.delete(&task.id).unwrap();
        assert!(project.tasks.get(&task.id).is_err());
        assert!(!run_directory.exists());
    }

    #[test]
    fn propose_rejects_confined_and_denied_paths() {
        let dir = tempfile::tempdir().unwrap();
        let (_state, project, task_id) = test_project(dir.path());
        let sink = RecordingSink::default();
        for (index, denied) in [
            "../escape.txt",
            r"C:\outside.txt",
            ".git/config",
            ".praide/runs/run-1/trace.json",
            ".env",
            ".ENV.local",
            ".npmrc",
            ".pypirc",
            "id_rsa.pub",
            "id_ed25519",
            "server.pem",
            "private.key",
            "archive.p12",
            "archive.pfx",
        ]
        .iter()
        .enumerate()
        {
            let run_id = format!("run-denied-{index}");
            let error = propose(
                project.as_ref(),
                &run_id,
                &task_id,
                &project.root,
                vec![PatchEdit::Write {
                    path: (*denied).to_string(),
                    content: "unsafe".into(),
                }],
                "path",
                None,
                &sink,
            )
            .unwrap_err();
            assert_eq!(error.code, ServiceErrorCode::Validation, "{denied}");
            assert!(error.message.contains("operation 1"), "{denied}");
            let patches = patch_list(project.as_ref(), &run_id).unwrap();
            assert_eq!(patches.len(), 1);
            assert_eq!(patches[0].status, PatchStatus::Running);
        }
    }

    #[test]
    fn propose_rejects_files_touched_by_another_pending_patch() {
        let dir = tempfile::tempdir().unwrap();
        let (_state, project, task_id) = test_project(dir.path());
        let sink = RecordingSink::default();
        let first = propose(
            project.as_ref(),
            "run-overlap",
            &task_id,
            &project.root,
            vec![PatchEdit::Write {
                path: "same.txt".into(),
                content: "first".into(),
            }],
            "first",
            None,
            &sink,
        )
        .unwrap();
        let error = propose(
            project.as_ref(),
            "run-overlap",
            &task_id,
            &project.root,
            vec![PatchEdit::Write {
                path: "same.txt".into(),
                content: "second".into(),
            }],
            "second",
            None,
            &sink,
        )
        .unwrap_err();

        assert_eq!(error.code, ServiceErrorCode::PatchConflict);
        assert_eq!(
            fs::read_to_string(dir.path().join("same.txt")).unwrap(),
            "first"
        );
        assert_eq!(
            patch_list(project.as_ref(), "run-overlap").unwrap().len(),
            2
        );
        assert_eq!(
            patch_get(project.as_ref(), "run-overlap", &first.id)
                .unwrap()
                .status,
            PatchStatus::Pending
        );
    }

    #[cfg(unix)]
    #[test]
    fn propose_rejects_symlink_escape_before_writing() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("escape")).unwrap();
        let (_state, project, task_id) = test_project(dir.path());
        let error = propose(
            project.as_ref(),
            "run-symlink",
            &task_id,
            &project.root,
            vec![PatchEdit::Write {
                path: "escape/outside.txt".into(),
                content: "unsafe".into(),
            }],
            "symlink",
            None,
            &RecordingSink::default(),
        )
        .unwrap_err();
        assert_eq!(error.code, ServiceErrorCode::Validation);
        assert!(!outside.path().join("outside.txt").exists());
        assert!(patch_list(project.as_ref(), "run-symlink")
            .unwrap()
            .is_empty());
    }

    #[test]
    fn propose_enforces_one_hundred_patch_limit_per_run() {
        let dir = tempfile::tempdir().unwrap();
        let (_state, project, task_id) = test_project(dir.path());
        let sink = RecordingSink::default();
        for index in 0..100 {
            propose(
                project.as_ref(),
                "run-100",
                &task_id,
                &project.root,
                vec![PatchEdit::Write {
                    path: format!("patch-{index}.txt"),
                    content: "x".into(),
                }],
                "limited",
                None,
                &sink,
            )
            .unwrap();
        }
        let error = propose(
            project.as_ref(),
            "run-100",
            &task_id,
            &project.root,
            vec![PatchEdit::Write {
                path: "patch-101.txt".into(),
                content: "x".into(),
            }],
            "limited",
            None,
            &sink,
        )
        .unwrap_err();
        assert_eq!(error.code, ServiceErrorCode::Validation);
        assert_eq!(error.message, "Run has reached the 100 patch limit");
        assert!(!dir.path().join("patch-101.txt").exists());
    }

    #[test]
    fn preflight_rejects_non_empty_and_directory_create_targets() {
        let dir = tempfile::tempdir().unwrap();
        let (_state, project, task_id) = test_project(dir.path());
        let patch = Patch {
            id: "create-conflict".into(),
            run_id: "run-create-conflict".into(),
            task_id: Some(task_id.clone()),
            rev: 1,
            attempt: 1,
            input: None,
            result: None,
            finished_at: None,
            title: "create".into(),
            summary: None,
            status: PatchStatus::Pending,
            created_at: now_ms(),
            applied_at: None,
            files: vec![PatchFile {
                path: "meanwhile.txt".into(),
                op: PatchOp::Create,
                base_sha256: None,
                before: None,
                after: "proposed".into(),
            }],
            steps: Vec::new(),
            proposed_edit_count: 0,
        };
        fs::write(dir.path().join("meanwhile.txt"), "created meanwhile").unwrap();
        let error = preflight_patch(project.as_ref(), &patch).unwrap_err();
        assert_eq!(error.code, ServiceErrorCode::PatchConflict);
        assert!(error.message.contains("target not empty"), "{error}");
        assert_eq!(patch.status, PatchStatus::Pending);
        assert!(patch_list(project.as_ref(), "run-create-conflict")
            .unwrap()
            .is_empty());
        assert!(!patch_journal_path(project.as_ref(), "run-create-conflict", &patch.id).exists());
        assert_eq!(
            fs::read_to_string(dir.path().join("meanwhile.txt")).unwrap(),
            "created meanwhile"
        );

        fs::create_dir(dir.path().join("directory-target")).unwrap();
        let mut directory_patch = patch;
        directory_patch.files[0].path = "directory-target".into();
        let directory_error = preflight_patch(project.as_ref(), &directory_patch).unwrap_err();
        assert_eq!(directory_error.code, ServiceErrorCode::PatchConflict);
        assert!(
            directory_error.message.contains("target not empty"),
            "{directory_error}"
        );
    }

    #[test]
    fn preflight_failure_on_second_operation_leaves_first_untouched() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a-first.txt"), "before").unwrap();
        fs::write(dir.path().join("z-blocking-file"), "block").unwrap();
        let (_state, project, task_id) = test_project(dir.path());
        let patch = Patch {
            id: "preflight-failure".into(),
            run_id: "run-rollback".into(),
            task_id: Some(task_id),
            rev: 1,
            attempt: 1,
            input: None,
            result: None,
            finished_at: None,
            title: "rollback".into(),
            summary: None,
            status: PatchStatus::Pending,
            created_at: now_ms(),
            applied_at: None,
            files: vec![
                PatchFile {
                    path: "a-first.txt".into(),
                    op: PatchOp::Modify,
                    base_sha256: Some(sha256(b"before")),
                    before: Some("before".into()),
                    after: "after".into(),
                },
                PatchFile {
                    path: "z-blocking-file/child.txt".into(),
                    op: PatchOp::Create,
                    base_sha256: None,
                    before: None,
                    after: "child".into(),
                },
            ],
            steps: Vec::new(),
            proposed_edit_count: 0,
        };
        let error = write_patch_files(project.as_ref(), "run-rollback", &patch).unwrap_err();
        assert_eq!(error.code, ServiceErrorCode::PatchConflict);
        assert!(error.message.contains("operation 2"));
        assert_eq!(
            fs::read_to_string(dir.path().join("a-first.txt")).unwrap(),
            "before"
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("z-blocking-file")).unwrap(),
            "block"
        );
        assert!(!dir.path().join("z-blocking-file/child.txt").exists());
        assert!(!patch_journal_path(project.as_ref(), "run-rollback", &patch.id).exists());
    }

    #[test]
    fn patch_apply_transitions_pending_once_and_rejects_applied_patch() {
        let dir = tempfile::tempdir().unwrap();
        let (_state, project, task_id) = test_project(dir.path());
        let sink = RecordingSink::default();
        let patch = propose(
            project.as_ref(),
            "run-1",
            &task_id,
            &project.root,
            vec![
                PatchEdit::Write {
                    path: "changed.txt".into(),
                    content: "after".into(),
                },
                PatchEdit::Write {
                    path: "new.txt".into(),
                    content: "new".into(),
                },
            ],
            "conflict",
            None,
            &sink,
        )
        .unwrap();
        assert_eq!(
            fs::read_to_string(dir.path().join("changed.txt")).unwrap(),
            "after"
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("new.txt")).unwrap(),
            "new"
        );
        patch_apply(project.as_ref(), "run-1", &patch.id, &sink).unwrap();
        let second = patch_apply(project.as_ref(), "run-1", &patch.id, &sink).unwrap_err();
        assert_eq!(second.code, ServiceErrorCode::InvalidTransition);

        assert_eq!(
            patch_discard(project.as_ref(), "run-1", &patch.id, false, &sink)
                .unwrap_err()
                .code,
            ServiceErrorCode::InvalidTransition
        );
        assert!(patch_discard(project.as_ref(), "../bad", &patch.id, false, &sink).is_err());
        assert!(patch_get(project.as_ref(), "bad/id", "patch").is_err());
    }

    #[cfg(windows)]
    #[test]
    fn windows_rejects_device_ads_and_trailing_characters_for_patch_paths() {
        let dir = tempfile::tempdir().unwrap();
        let (_state, project, task_id) = test_project(dir.path());
        let sink = RecordingSink::default();
        for path in [
            ".env.",
            ".env ",
            ".env::$DATA",
            ".env:x",
            "NUL",
            "con.txt",
            "a/NUL/b",
        ] {
            assert!(resolve_in_project(dir.path(), path).is_err(), "{path}");
            assert!(read_file(dir.path(), path, None).is_err(), "{path}");
            let names = list_files(dir.path(), "", None).unwrap();
            assert!(!names.iter().any(|entry| entry.name == path));
            let error = propose(
                project.as_ref(),
                "run-1",
                &task_id,
                &project.root,
                vec![PatchEdit::Write {
                    path: path.into(),
                    content: "secret".into(),
                }],
                "windows",
                None,
                &sink,
            )
            .unwrap_err();
            assert_eq!(error.code, ServiceErrorCode::Validation);
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_junction_confinement_rejects_outside_and_allows_inside() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("outside.txt"), "outside").unwrap();
        let outside_link = dir.path().join("outside-link");
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&outside_link)
            .arg(outside.path())
            .status()
            .unwrap();
        assert!(status.success());
        assert!(resolve_in_project(dir.path(), "outside-link/outside.txt").is_err());
        assert!(read_file(dir.path(), "outside-link/outside.txt", None).is_err());

        fs::create_dir_all(dir.path().join("src")).unwrap();
        let inside_link = dir.path().join("inside-link");
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&inside_link)
            .arg(dir.path().join("src"))
            .status();
        if let Ok(status) = status {
            if status.success() {
                fs::create_dir_all(dir.path().join("src")).unwrap();
                assert!(resolve_in_project(dir.path(), "inside-link/new.txt").is_ok());
            }
        }
    }
}
