import { ChangeDetectionStrategy, Component, computed, effect, inject, input, signal } from '@angular/core';
import type { PatchSummary, PatchView } from '../../shared/models/agent.model';
import { PatchService } from '../../core/services/patches/patch.service';
import { TaskService } from '../tasks/task.service';

@Component({
  selector: 'task-timeline',
  standalone: true,
  templateUrl: './task-timeline.html',
  styleUrl: './task-timeline.scss',
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class TaskTimeline {
  readonly patchService = inject(PatchService);
  readonly taskService = inject(TaskService);
  readonly taskId = input<string | undefined>();
  readonly items = computed(() => {
    const taskId = this.taskId();
    if (!taskId) return [];
    return this.patchService.all()
      .filter((patch) => patch.taskId === taskId)
      .sort((a, b) => a.createdAt - b.createdAt || a.id.localeCompare(b.id))
      .map((patch, index) => ({ patch, n: index + 1, label: patch.title.trim() || `Response ${index + 1}` }));
  });
  readonly views = signal<Record<string, PatchView>>({});
  readonly loadFailed = signal(false);
  readonly viewFailed = signal<Set<string>>(new Set());
  readonly expanded = signal<Set<string>>(new Set());
  readonly patchBusy = signal<Set<string>>(new Set());
  readonly patchErrors = signal<Record<string, string>>({});
  readonly discardConflicts = signal<Record<string, string>>({});
  private readonly inFlight = new Map<string, number>();
  private readonly failedViewRevs = new Map<string, number>();
  private previousTaskId: string | undefined;

  constructor() {
    effect(() => {
      const taskId = this.taskId();
      const items = this.items();
      if (taskId !== this.previousTaskId) {
        this.previousTaskId = taskId;
        this.expanded.set(new Set());
        this.loadFailed.set(false);
        this.viewFailed.set(new Set());
        this.failedViewRevs.clear();
        if (taskId !== undefined) {
          this.loadFailed.set(false);
          void this.patchService.refreshTask(taskId).then((ok) => {
            if (this.taskId() === taskId) this.loadFailed.set(!ok);
          });
        }
      }
      const ids = new Set(items.map(({ patch }) => patch.id));
      this.views.update((views) => Object.fromEntries(Object.entries(views).filter(([id]) => ids.has(id))));
      this.viewFailed.update((failed) => new Set([...failed].filter((id) => ids.has(id))));
      for (const { patch } of items) {
        const view = this.views()[patch.id];
        if (view && view.rev >= patch.rev) continue;
        if (this.failedViewRevs.get(patch.id) === patch.rev) continue;
        if (this.failedViewRevs.has(patch.id)) {
          this.failedViewRevs.delete(patch.id);
          this.viewFailed.update((failed) => { const next = new Set(failed); next.delete(patch.id); return next; });
        }
        if (this.inFlight.get(patch.id) === patch.rev) continue;
        void this.loadView(patch);
      }
    });
  }

  async retryResponses(): Promise<void> {
    const taskId = this.taskId();
    if (!taskId) return;
    this.loadFailed.set(false);
    const ok = await this.patchService.refreshTask(taskId);
    if (this.taskId() === taskId) this.loadFailed.set(!ok);
  }

  retryView(patch: PatchSummary): void {
    this.failedViewRevs.delete(patch.id);
    this.viewFailed.update((failed) => { const next = new Set(failed); next.delete(patch.id); return next; });
    void this.loadView(patch);
  }

  private async loadView(patch: PatchSummary): Promise<void> {
    this.inFlight.set(patch.id, patch.rev);
    const loaded = await this.patchService.view(patch.runId, patch.id, patch.rev);
    const current = this.items().find(({ patch: currentPatch }) => currentPatch.id === patch.id)?.patch;
    if (loaded && current && loaded.rev >= current.rev) {
      this.views.update((views) => ({ ...views, [patch.id]: loaded }));
      this.viewFailed.update((failed) => { const next = new Set(failed); next.delete(patch.id); return next; });
      this.failedViewRevs.delete(patch.id);
    } else if (!loaded && current?.rev === patch.rev) {
      this.viewFailed.update((failed) => new Set(failed).add(patch.id));
      this.failedViewRevs.set(patch.id, patch.rev);
    }
    if (this.inFlight.get(patch.id) === patch.rev) this.inFlight.delete(patch.id);
  }

  status(patch: PatchSummary): string {
    if (patch.status === 'running') return 'Working';
    if (patch.status === 'pending') return 'Needs your decision';
    if (patch.status === 'applied') return 'Done';
    if (patch.status === 'discarded') return 'Discarded';
    return patch.journaled ? 'Failed, changes are on disk' : 'Failed';
  }

  canDecide(patch: PatchSummary): boolean {
    return patch.status === 'pending' || (patch.status === 'failed' && patch.journaled === true);
  }

  stepTitle(subtaskId: string): string {
    return this.taskService.get(this.taskId() ?? '')?.subTasks?.find((subtask) => subtask.id === subtaskId)?.title
      ?? subtaskId.slice(0, 8);
  }

  attempt(patchId: string): number {
    return this.views()[patchId]?.attempt ?? 0;
  }

  toggleFiles(patchId: string): void {
    this.expanded.update((expanded) => {
      const next = new Set(expanded);
      if (next.has(patchId)) next.delete(patchId);
      else next.add(patchId);
      return next;
    });
  }

  async keepPatch(runId: string, patchId: string): Promise<void> {
    if (!this.beginPatchAction(patchId)) return;
    try {
      const result = await this.patchService.apply(runId, patchId);
      if (result?.kind === 'conflict' || result?.kind === 'error') {
        this.patchErrors.update((errors) => ({ ...errors, [patchId]: result.message }));
      }
    } finally { this.endPatchAction(patchId); }
  }

  async discardPatch(runId: string, patchId: string, force = false): Promise<void> {
    if (!this.beginPatchAction(patchId)) return;
    try {
      const result = await this.patchService.discard(runId, patchId, force);
      if (result && 'kind' in result) {
        if (result.kind === 'conflict') this.discardConflicts.update((conflicts) => ({ ...conflicts, [patchId]: result.message }));
        else this.patchErrors.update((errors) => ({ ...errors, [patchId]: result.message }));
      }
    } finally { this.endPatchAction(patchId); }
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
    this.patchErrors.update((errors) => { const next = { ...errors }; delete next[patchId]; return next; });
    this.cancelDiscardConflict(patchId);
    return true;
  }

  private endPatchAction(patchId: string): void {
    this.patchBusy.update((busy) => { const next = new Set(busy); next.delete(patchId); return next; });
  }
}
