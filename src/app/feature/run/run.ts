import {
  ChangeDetectionStrategy,
  Component,
  computed,
  effect,
  inject,
  input,
  output,
  signal,
} from '@angular/core';
import { NgIcon, provideIcons } from '@ng-icons/core';
import { lucideTrash } from '@ng-icons/lucide';
import { RunRecord } from '../../shared/models/agent.model';
import { TaskItem } from '../tasks/task.service';
import { PatchService } from '../../core/services/patches/patch.service';
import { RunService } from '../../core/services/runs/run.service';

type RunState = 'running' | 'needs_review' | 'failed' | 'completed';

const LABELS: Record<RunState, string> = {
  running: 'Running',
  needs_review: 'Needs review',
  failed: 'Failed',
  completed: 'Done',
};

@Component({
  selector: 'run-item',
  templateUrl: './run.html',
  styleUrl: './run.scss',
  standalone: true,
  imports: [NgIcon],
  providers: [provideIcons({ lucideTrash })],
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class RunItem {
  private readonly patchService = inject(PatchService);
  private readonly runService = inject(RunService);
  readonly run = input.required<RunRecord>();
  /** Used only to turn step subtask ids into titles. */
  readonly subtasks = input<TaskItem['subTasks']>([]);
  readonly runDeleted = output<string>();

  readonly patches = computed(() => this.patchService.forRun(this.run().runId)());
  readonly patchFiles = signal<Record<string, string[]>>({});
  readonly expandedPatchFiles = signal<Set<string>>(new Set());
  readonly patchBusy = signal<Set<string>>(new Set());
  readonly patchErrors = signal<Record<string, string>>({});
  readonly discardConflicts = signal<Record<string, string>>({});

  readonly pendingPatches = computed(
    () => this.patches().filter((patch) => patch.status === 'pending').length,
  );

  private loadSeq = 0;
  private refreshedRunId: string | null = null;
  private filesRunId: string | null = null;
  readonly state = computed<RunState>(() => {
    const r = this.run();
    if (!r.outcome && !r.endedAt) return 'running';
    return (r.outcome as RunState) ?? 'needs_review';
  });
  readonly label = computed(() => LABELS[this.state()] ?? this.state());
  readonly shortId = computed(() => this.run().runId.slice(0, 8));

  readonly started = computed(() => {
    const t = this.run().startedAt;
    return t ? new Date(t) : null;
  });

  readonly duration = computed(() => {
    const { startedAt, endedAt } = this.run();
    if (!startedAt || !endedAt) return null;
    const secs = Math.max(0, Math.round((+new Date(endedAt) - +new Date(startedAt)) / 1000));
    if (secs < 60) return `${secs}s`;
    const m = Math.floor(secs / 60);
    return m < 60 ? `${m}m ${secs % 60}s` : `${Math.floor(m / 60)}h ${m % 60}m`;
  });

  readonly steps = computed(() => {
    const titles = new Map((this.subtasks() ?? []).map((s) => [s.id, s.title]));
    return (this.run().steps ?? []).map((s) => ({
      ...s,
      title: titles.get(s.subtaskId) ?? s.subtaskId.slice(0, 8),
    }));
  });

  constructor() {
    effect(() => {
      const runId = this.run().runId;
      if (this.state() === 'running' || this.refreshedRunId === runId) return;
      this.refreshedRunId = runId;
      void this.patchService.refresh();
    });
    effect(() => {
      const runId = this.run().runId;
      const patchIds = this.patches().map((patch) => patch.id);
      if (this.filesRunId !== runId) {
        this.filesRunId = runId;
        this.patchFiles.set({});
        this.expandedPatchFiles.set(new Set());
      }
      this.patchFiles.update((files) => {
        const visibleFiles: Record<string, string[]> = {};
        for (const patchId of patchIds) {
          if (files[patchId]) visibleFiles[patchId] = files[patchId];
        }
        return visibleFiles;
      });
      void this.collectFiles(runId, patchIds);
    });
  }

  private async collectFiles(runId: string, patchIds: string[]): Promise<void> {
    const seq = ++this.loadSeq;
    const records = await Promise.all(patchIds.map((id) => this.patchService.load(runId, id)));
    if (seq !== this.loadSeq) return; // a newer load superseded this one
    const filesByPatch: Record<string, string[]> = {};
    for (const record of records) {
      if (record) {
        filesByPatch[record.id] = [...new Set(record.files.map((file) => file.path))];
      }
    }
    this.patchFiles.set(filesByPatch);
  }

  async keepPatch(patchId: string): Promise<void> {
    if (!this.beginPatchAction(patchId)) return;
    try {
      const result = await this.patchService.apply(this.run().runId, patchId);
      if (result?.kind === 'conflict' || result?.kind === 'error') {
        this.patchErrors.update((errors) => ({ ...errors, [patchId]: result.message }));
      }
    } finally {
      this.endPatchAction(patchId);
    }
  }

  async discardPatch(patchId: string, force = false): Promise<void> {
    if (!this.beginPatchAction(patchId)) return;
    try {
      const result = await this.patchService.discard(this.run().runId, patchId, force);
      if (result && 'kind' in result) {
        if (result.kind === 'conflict') {
          this.discardConflicts.update((conflicts) => ({
            ...conflicts,
            [patchId]: result.message,
          }));
        } else {
          this.patchErrors.update((errors) => ({ ...errors, [patchId]: result.message }));
        }
      }
    } finally {
      this.endPatchAction(patchId);
    }
  }

  cancelDiscardConflict(patchId: string): void {
    this.discardConflicts.update((conflicts) => {
      const next = { ...conflicts };
      delete next[patchId];
      return next;
    });
  }

  private beginPatchAction(patchId: string): boolean {
    if (this.patchBusy().has(patchId)) return false;
    this.patchBusy.update((busy) => new Set(busy).add(patchId));
    this.patchErrors.update((errors) => {
      const next = { ...errors };
      delete next[patchId];
      return next;
    });
    this.cancelDiscardConflict(patchId);
    return true;
  }

  private endPatchAction(patchId: string): void {
    this.patchBusy.update((busy) => {
      const next = new Set(busy);
      next.delete(patchId);
      return next;
    });
  }

  togglePatchFiles(patchId: string): void {
    this.expandedPatchFiles.update((expanded) => {
      const next = new Set(expanded);
      if (next.has(patchId)) next.delete(patchId);
      else next.add(patchId);
      return next;
    });
  }

  async deleteRun(event: MouseEvent): Promise<void> {
    event.stopPropagation();
    const runId = this.run().runId;
    if (await this.runService.deleteRun(runId)) this.runDeleted.emit(runId);
  }
}
