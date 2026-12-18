import { Injectable, computed, inject, signal } from '@angular/core';
import type { Signal } from '@angular/core';
import { WorkflowService } from './workflow.service';
import { RunFeedback, RunPlan, RunRecord, WorkflowScope } from '../../../shared/models/agent.model';
import { TaskItem } from '../../../feature/tasks/task.service';
import { NodeStore } from '../../store/node.store';
import { RunStore } from '../../store/run.store';
import { TaskStore } from '../../store/task.store';
import { NoticeManager } from '../notification/notification.service';
import { handleApiError } from '../tauri/api-error';
import { WorkApiService } from '../tauri/work-api.service';

export type RunResult =
  | { kind: 'started'; run: RunRecord }
  | { kind: 'trust-required' }
  | { kind: 'choice-required' };

@Injectable({ providedIn: 'root' })
export class RunService {
  private readonly plans = signal<Record<string, RunPlan>>({});
  private planGeneration = 0;
  private readonly api = inject(WorkApiService);
  private readonly store = inject(RunStore);
  private readonly tasks = inject(TaskStore);
  private readonly nodes = inject(NodeStore);
  private readonly workflows = inject(WorkflowService);
  private readonly notices = inject(NoticeManager);

  readonly current = this.store.current;
  readonly isRunning = computed(() => {
    const current = this.current();
    if (!current || current.endedAt || current.outcome) return false;
    const task = current.taskId ? this.tasks.records()[current.taskId] : undefined;
    return !task || task.status === 'running';
  });

  logLines(runId: string): Signal<string[]> {
    return this.store.logLines(runId);
  }

  planFor(taskId: string): Signal<RunPlan | undefined> {
    return computed(() => this.plans()[taskId]);
  }

  planOf(taskId: string): RunPlan | undefined {
    return this.plans()[taskId];
  }

  async refreshPlan(taskId: string): Promise<RunPlan | undefined> {
    const generation = this.planGeneration;
    try {
      const plan = await this.api.runPlan(taskId);
      if (generation !== this.planGeneration) return undefined;
      this.plans.update((plans) => ({ ...plans, [plan.taskId]: plan }));
      return plan;
    } catch (error) {
      if (generation !== this.planGeneration) return undefined;
      if ((error as { code?: string })?.code === 'NotFound') {
        this.dropPlan(taskId);
        return undefined;
      }
      await handleApiError(error, this.notices);
      return undefined;
    }
  }

  hasPlan(taskId: string): boolean {
    return taskId in this.plans();
  }

  cachedPlanTaskIds(): string[] {
    return Object.keys(this.plans());
  }

  dropPlan(taskId: string): void {
    this.plans.update((plans) => {
      if (!(taskId in plans)) return plans;
      const next = { ...plans };
      delete next[taskId];
      return next;
    });
  }

  attemptCount(task: TaskItem): number {
    return task.runs?.length ?? 0;
  }

  lastRunId(task: TaskItem): string | undefined {
    return task.runs?.[task.runs.length - 1];
  }

  resumeInfo(task: TaskItem): { attempt: number; done: number; total: number; pending: number } {
    const subtasks = task.subTasks ?? [];
    const done = subtasks.filter((subtask) =>
      subtask.status === 'needs_review' || subtask.status === 'completed'
    ).length;
    return {
      attempt: this.attemptCount(task),
      done,
      total: subtasks.length,
      pending: subtasks.length - done,
    };
  }

  async loadRunsFor(task: TaskItem, limit = 5): Promise<RunRecord[]> {
    const count = Number.isFinite(limit) ? Math.max(0, Math.floor(limit)) : 50;
    if (count === 0) return [];
    const runIds = [...new Set((task.runs ?? []).slice(-count).reverse())];
    const records: RunRecord[] = [];

    for (const runId of runIds) {
      const cached = this.store.record(runId)();
      if (cached) {
        records.push(cached);
        continue;
      }

      try {
        const record = await this.api.runGet(runId);
        if (record) {
          this.store.setRecord(record);
          records.push(record);
        }
      } catch (error) {
        if ((error as { code?: string })?.code !== 'NotFound') {
          await handleApiError(error, this.notices);
        }
      }
    }

    return records;
  }

  canRun(task: TaskItem): boolean {
    return this.runDisabledReason(task) === null;
  }

  runDisabledReason(task: TaskItem): string | null {
    if (!this.nodes.rootPath()) return 'Open a project before starting a workflow.';
    if (this.isRunning()) return 'Another workflow is running.';
    const plan = this.plans()[task.id];
    if (!plan) return 'Checking…';
    if (!plan.run.allowed) return plan.run.blocker?.message ?? 'Run is not available.';
    return this.startBlocker(task);
  }

  startBlocker(task: TaskItem): string | null {
    if (!this.nodes.rootPath()) return 'Open a project before starting a workflow.';
    if (this.isRunning()) return 'Another workflow is running.';
    const active = this.workflows.active();
    const needsChoice = this.workflows.needsChoice?.() ?? false;
    if (!active && !needsChoice) return 'No workflows are available.';
    if (active && active.status !== 'ok') return active.message ?? 'The active workflow source is not available.';
    if (active?.source === 'project') {
      const trustState = this.workflows.trustState?.() ??
        (this.workflows.needsTrustReview() ? 'unreviewed' : null);
      if (trustState === 'unreviewed') {
        return "Workflows in this project haven't been reviewed; review them in Settings";
      }
      if (trustState === 'changed') {
        return "Workflows changed since you approved them; review the changes in Settings";
      }
    }
    return null;
  }

  async run(taskId: string, feedback?: RunFeedback): Promise<RunResult | undefined> {
    const task = this.tasks.records()[taskId];
    if (!task) {
      await handleApiError(
        { code: 'NotFound', message: `Task ${taskId} was not found.` },
        this.notices,
      );
      return undefined;
    }
    if (this.startBlocker(task) !== null) return undefined;
    try {
      const run = await this.api.runStart(taskId, task.rev, feedback);
      return { kind: 'started', run };
    } catch (error) {
      if ((error as { code?: string })?.code === 'TrustRequired') {
        return { kind: 'trust-required' };
      }
      if ((error as { code?: string })?.code === 'WorkflowChoiceRequired') {
        return { kind: 'choice-required' };
      }
      await handleApiError(error, this.notices);
      return undefined;
    }
  }

  async chooseAndRun(
    taskId: string,
    scope: WorkflowScope,
  ): Promise<RunResult | undefined> {
    if (!(await this.workflows.choose(scope))) return undefined;
    return this.run(taskId);
  }

  async cancel(): Promise<void> {
    try {
      await this.api.runCancel();
    } catch (error) {
      await handleApiError(error, this.notices);
    }
  }

  async refresh(): Promise<void> {
    try {
      await this.store.refresh();
    } catch (error) {
      await handleApiError(error, this.notices);
    }
  }

  async loadHistory(limit: number): Promise<RunRecord[] | undefined> {
    try {
      const history = await this.api.runList(limit);
      this.store.setHistory(history);
      return history;
    } catch (error) {
      await handleApiError(error, this.notices);
      return undefined;
    }
  }

  async deleteRun(runId: string): Promise<boolean> {
    try {
      await this.api.runDelete(runId);
      this.store.remove(runId);
      return true;
    } catch (error) {
      await handleApiError(error, this.notices);
      return false;
    }
  }

  async loadLog(runId: string, maxLines: number): Promise<string[] | undefined> {
    try {
      const lines = await this.api.runLog(runId, maxLines);
      this.store.setLog(runId, lines);
      return lines;
    } catch (error) {
      await handleApiError(error, this.notices);
      return undefined;
    }
  }

  clear(): void {
    this.planGeneration++;
    this.store.clear();
    this.plans.set({});
  }
}
