import type { NewSubTask, NewTask, TaskItem } from '../../feature/tasks/task.service';

export type WorkflowScope = 'project' | 'global' | 'bundled';
export type RunOutcome = 'needs_review' | 'failed';

export interface RunStep {
  subtaskId: string;
  startedAt: number;
  endedAt?: number;
  outcome?: 'needs_review' | 'failed';
  summary?: string;
  reason?: string;
}

export interface RunRecord {
  runId: string;
  taskId: string | null;
  workflow: string;
  source: WorkflowScope;
  scriptHash: string;
  startedAt: number;
  endedAt?: number;
  outcome?: RunOutcome;
  reason?: string;
  summary?: string;
  steps?: RunStep[];
}

export interface WorkflowSourceStatus {
  source: WorkflowScope;
  folder: string;
  status: 'empty' | 'ok' | 'no-entry' | 'reserved-name';
  entry?: string;
  message?: string;
  warnings: string[];
  trusted: boolean | null;
}

export interface WorkflowStatus {
  active: WorkflowScope | null;
  sources: WorkflowSourceStatus[];
  needsChoice: boolean;
  choice: WorkflowScope | null;
  choiceIssue?: string;
  choiceOptions: { project: boolean; bundled: boolean; global: boolean };
  activeVia: 'project' | 'chosen' | 'fallback' | null;
}

export type PatchStatus = 'running' | 'pending' | 'applied' | 'discarded' | 'failed';

export type RunPlanKind = 'start' | 'retry' | 'resume' | 'taskChanged';
export type RunPlanBlockerReason =
  | 'running'
  | 'pendingPatch'
  | 'journaledFailure'
  | 'unchanged'
  | 'dependency'
  | 'noRun'
  | 'taskStatus';

export interface RunPlanBlocker {
  code: ApiErrorCode;
  reason: RunPlanBlockerReason;
  message: string;
}

export interface RunPlanPatch {
  id: string;
  index: number;
  status: PatchStatus;
  attempt: number;
  journaled: boolean;
}

export interface RunPlan {
  taskId: string;
  taskRev: number;
  patchCount: number;
  lastPatch?: RunPlanPatch;
  stale: boolean;
  run: { allowed: boolean; kind?: RunPlanKind; blocker?: RunPlanBlocker };
  feedback: { allowed: boolean; blocker?: RunPlanBlocker };
}

export interface RunFeedbackAttachment {
  path: string;
}

export interface RunFeedback {
  text?: string;
  attachments?: RunFeedbackAttachment[];
}

export interface PatchSummary {
  id: string;
  runId: string;
  taskId: string | null;
  rev: number;
  title: string;
  summary?: string;
  status: PatchStatus;
  createdAt: number;
  appliedAt?: number;
  journaled?: boolean;
}

export type PatchInputKind = 'task' | 'feedback' | 'message';
export interface PatchAttachment { path: string }
export interface PatchInput {
  kind: PatchInputKind;
  text: string;
  taskRev: number;
  taskHash: string;
  attachments: PatchAttachment[];
}
export type PatchResultOutcome = 'needs_review' | 'failed';
export interface PatchResult { outcome: PatchResultOutcome; summary?: string; reason?: string }
export type PatchOp = 'create' | 'modify';
export interface PatchStepFile { path: string; op: PatchOp }
export interface PatchStepResult { outcome: RunOutcome; summary?: string; reason?: string }
export interface PatchStep {
  subtaskId: string;
  startedAt: number;
  finishedAt?: number;
  result?: PatchStepResult;
  files: PatchStepFile[];
}
export interface PatchViewFile { path: string; op: PatchOp }
export interface PatchView extends PatchSummary {
  attempt: number;
  input?: PatchInput;
  result?: PatchResult;
  finishedAt?: number;
  files: PatchViewFile[];
  steps: PatchStep[];
  proposedEditCount: number;
  journaled: boolean;
}
export interface PatchThinkingEntry { at: number; subtaskId: string | null; text: string }
export interface PatchThinkingChunk { entries: PatchThinkingEntry[]; nextOffset: number; reset: boolean }

export interface PatchFile {
  path: string;
  op: PatchOp;
  baseSha256?: string;
  before?: string;
  after: string;
}

export interface Patch extends PatchSummary {
  attempt: number;
  input?: PatchInput;
  result?: PatchResult;
  finishedAt?: number;
  steps: PatchStep[];
  proposedEditCount: number;
  files: PatchFile[];
}

export interface WorkflowTemplate {
  id: string;
  title: string;
  description: string;
}

export interface WorkflowTrustStatus {
  hasWorkflows: boolean;
  trusted: boolean;
  folderHash: string;
  approvedHash?: string;
  files: { path: string; size: number; sha256: string }[];
  changes: { path: string; change: 'added' | 'modified' | 'removed' }[];
}

export type TrustState = 'unknown' | 'none' | 'unreviewed' | 'changed' | 'trusted';

export interface TrustSummary {
  added: number;
  modified: number;
  removed: number;
  detailsAvailable: boolean;
}

export interface WorkflowTrustReview {
  state: TrustState;
  files: WorkflowTrustStatus['files'];
  changes: WorkflowTrustStatus['changes'];
}

export interface BatchTaskItem extends NewTask {
  key: string;
  dependsOnKey?: string;
}

export interface TaskProposal {
  id: string;
  kind: 'task';
  status: 'pending' | 'accepted' | 'rejected';
  presentation: 'display' | 'notify';
  runId: string;
  taskId?: string;
  workflow: string;
  payload: NewTask;
  createdTaskId?: string;
  createdTaskIds?: string[];
  seenAt?: number;
  createdAt: number;
  decidedAt?: number;
  schemaVersion: number;
  rev: number;
}

export interface TasksProposal extends Omit<TaskProposal, 'kind' | 'payload'> {
  kind: 'tasks';
  payload: { sourceTaskId?: string; items: BatchTaskItem[] };
}

export interface SubtasksProposal extends Omit<TaskProposal, 'kind' | 'payload'> {
  kind: 'subtasks';
  payload: { taskId: string; items: NewSubTask[] };
}

export type Proposal = TaskProposal | TasksProposal | SubtasksProposal;
export type ProposalPayload = Proposal['payload'];
export type SourceAction = 'keep' | 'delete';

export interface AcceptResult {
  proposal: Proposal;
  tasks: TaskItem[];
}

export interface RunStartedEvent {
  runId: string;
  taskId: string | null;
  workflow: string;
}

export interface RunLogEvent {
  runId: string;
  lines: string[];
}

export interface RunFinishedEvent {
  runId: string;
  taskId: string | null;
  outcome: RunOutcome;
  reason?: string;
}

export interface RunStepEvent {
  runId: string;
  taskId: string;
  subtaskId: string;
  status: 'running' | 'needs_review' | 'failed';
  summary?: string;
  reason?: string;
}

export interface ProposalDeletedEvent {
  id: string;
}

export type RunState = Pick<RunRecord, 'runId' | 'taskId'> &
  Partial<Omit<RunRecord, 'runId' | 'taskId'>>;

export type ApiErrorCode =
  | 'AlreadyOpen'
  | 'NotFound'
  | 'StaleRev'
  | 'InvalidTransition'
  | 'Forbidden'
  | 'Validation'
  | 'Io'
  | 'Corrupt'
  | 'NoProject'
  | 'RunActive'
  | 'TrustRequired'
  | 'WorkflowChoiceRequired'
  | 'RuntimeUnavailable'
  | 'ContextTooLarge'
  | 'ModelUnavailable'
  | 'ModelError'
  | 'PatchConflict'
  | 'BadArgs';
