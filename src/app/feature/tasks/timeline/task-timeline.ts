import { NgTemplateOutlet } from '@angular/common';
import {
  ChangeDetectionStrategy,
  Component,
  computed,
  DestroyRef,
  effect,
  inject,
  input,
  output,
  signal,
} from '@angular/core';
import { NgIcon, provideIcons } from '@ng-icons/core';
import {
  lucideChevronDown,
  lucideChevronRight,
  lucideCornerDownRight,
  lucideDiff,
} from '@ng-icons/lucide';
import { PatchService } from '../../../core/services/patches/patch.service';
import { FileIcon } from '../../../shared/components/file-icon';
import { PatchThinkingEntry, PatchView, PatchSummary } from '../../../shared/models/agent.model';
import { TaskService } from '../task.service';
import { ClampOverflow } from '../../../shared/directives/clamp-overflow';

/** What the per-file icon button emits. The parent decides how to show the change. */
export interface TimelineFileRef {
  runId: string;
  patchId: string;
  path: string;
}

@Component({
  selector: 'task-timeline',
  standalone: true,
  imports: [NgIcon, NgTemplateOutlet, FileIcon, ClampOverflow],
  providers: [
    provideIcons({ lucideChevronDown, lucideChevronRight, lucideDiff, lucideCornerDownRight }),
  ],
  templateUrl: './task-timeline.html',
  styleUrl: './task-timeline.scss',
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class TaskTimeline {
  private readonly destroyRef = inject(DestroyRef);
  readonly patchService = inject(PatchService);
  readonly taskService = inject(TaskService);
  readonly taskId = input<string | undefined>();
  /** The per-file icon button. */
  readonly openDiff = output<TimelineFileRef>();

  readonly items = computed(() => {
    const taskId = this.taskId();
    if (!taskId) return [];
    return this.patchService
      .all()
      .filter((patch) => patch.taskId === taskId)
      .sort((a, b) => a.createdAt - b.createdAt || a.id.localeCompare(b.id))
      .map((patch, index) => ({
        patch,
        n: index + 1,
        label: patch.title.trim() || `Response ${index + 1}`,
      }));
  });
  readonly views = signal<Record<string, PatchView>>({});
  readonly thinking = signal<Record<string, PatchThinkingEntry[]>>({});
  readonly thinkingFailed = signal<Set<string>>(new Set());
  readonly loadFailed = signal(false);
  readonly viewFailed = signal<Set<string>>(new Set());
  /** Responses whose file list is open. */
  readonly expanded = signal<Set<string>>(new Set());
  /** Feedback bubbles shown in full instead of clamped. */
  readonly openBubbles = signal<Set<string>>(new Set());
  readonly patchBusy = signal<Set<string>>(new Set());
  readonly patchErrors = signal<Record<string, string>>({});
  readonly discardConflicts = signal<Record<string, string>>({});
  private readonly inFlight = new Map<string, number>();
  private readonly thinkingOffsets = new Map<string, number>();
  private readonly thinkingInFlight = new Set<string>();
  private readonly thinkingTimers = new Map<string, ReturnType<typeof setTimeout>>();
  private readonly failedViewRevs = new Map<string, number>();
  private previousTaskId: string | undefined;

  constructor() {
    this.destroyRef.onDestroy(() => {
      for (const timer of this.thinkingTimers.values()) clearTimeout(timer);
      this.thinkingTimers.clear();
    });
    effect(() => {
      const taskId = this.taskId();
      const items = this.items();
      if (taskId !== this.previousTaskId) {
        this.previousTaskId = taskId;
        this.expanded.set(new Set());
        this.openBubbles.set(new Set());
        this.loadFailed.set(false);
        this.viewFailed.set(new Set());
        this.failedViewRevs.clear();
        for (const timer of this.thinkingTimers.values()) clearTimeout(timer);
        this.thinkingTimers.clear();
        this.thinkingOffsets.clear();
        this.thinkingInFlight.clear();
        this.thinking.set({});
        this.thinkingFailed.set(new Set());
        if (taskId !== undefined) {
          this.loadFailed.set(false);
          void this.patchService.refreshTask(taskId).then((ok) => {
            if (this.taskId() === taskId) this.loadFailed.set(!ok);
          });
        }
      }
      const ids = new Set(items.map(({ patch }) => patch.id));
      this.views.update((views) =>
        Object.fromEntries(Object.entries(views).filter(([id]) => ids.has(id))),
      );
      this.viewFailed.update((failed) => new Set([...failed].filter((id) => ids.has(id))));
      this.thinking.update((entries) =>
        Object.fromEntries(Object.entries(entries).filter(([id]) => ids.has(id))),
      );
      this.thinkingFailed.update((failed) => new Set([...failed].filter((id) => ids.has(id))));
      for (const { patch } of items) {
        this.syncThinking(patch);
        const view = this.views()[patch.id];
        if (view && view.rev >= patch.rev) continue;
        if (this.failedViewRevs.get(patch.id) === patch.rev) continue;
        if (this.failedViewRevs.has(patch.id)) {
          this.failedViewRevs.delete(patch.id);
          this.viewFailed.update((failed) => {
            const next = new Set(failed);
            next.delete(patch.id);
            return next;
          });
        }
        if (this.inFlight.get(patch.id) === patch.rev) continue;
        void this.loadView(patch);
      }
    });
  }

  retryThinking(patch: PatchSummary): void {
    this.thinkingFailed.update((failed) => {
      const next = new Set(failed);
      next.delete(patch.id);
      return next;
    });
    void this.readThinkingPage(patch);
  }

  private syncThinking(patch: PatchSummary): void {
    if (this.thinkingTimers.has(patch.id) || this.thinkingInFlight.has(patch.id)) return;
    if (this.thinkingFailed().has(patch.id)) return;
    void this.readThinkingPage(patch);
  }

  private async readThinkingPage(patch: PatchSummary): Promise<void> {
    if (this.thinkingInFlight.has(patch.id)) return;
    this.thinkingInFlight.add(patch.id);
    const offset = this.thinkingOffsets.get(patch.id) ?? 0;
    try {
      const chunk = await this.patchService.thinking(patch.runId, patch.id, offset);
      const current = this.items().find(({ patch: item }) => item.id === patch.id)?.patch;
      if (!current) return;
      if (!chunk) {
        this.thinkingFailed.update((failed) => new Set(failed).add(patch.id));
        if (current.status === 'running') this.scheduleThinkingRead(current, 1500);
        return;
      }
      this.thinkingFailed.update((failed) => {
        const next = new Set(failed);
        next.delete(patch.id);
        return next;
      });
      if (chunk.reset) this.thinking.update((entries) => ({ ...entries, [patch.id]: [] }));
      if (chunk.entries.length) {
        this.thinking.update((entries) => ({
          ...entries,
          [patch.id]: [...(chunk.reset ? [] : (entries[patch.id] ?? [])), ...chunk.entries],
        }));
      }
      this.thinkingOffsets.set(patch.id, chunk.nextOffset);
      if (chunk.nextOffset > (chunk.reset ? 0 : offset)) {
        this.scheduleThinkingRead(current, 0);
      } else if (current.status === 'running') {
        this.scheduleThinkingRead(current, 750);
      }
    } finally {
      this.thinkingInFlight.delete(patch.id);
    }
  }

  private scheduleThinkingRead(patch: PatchSummary, delay: number): void {
    if (this.thinkingTimers.has(patch.id)) return;
    const timer = setTimeout(() => {
      this.thinkingTimers.delete(patch.id);
      const current = this.items().find(({ patch: item }) => item.id === patch.id)?.patch;
      if (current) void this.readThinkingPage(current);
    }, delay);
    this.thinkingTimers.set(patch.id, timer);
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
    this.viewFailed.update((failed) => {
      const next = new Set(failed);
      next.delete(patch.id);
      return next;
    });
    void this.loadView(patch);
  }

  private async loadView(patch: PatchSummary): Promise<void> {
    this.inFlight.set(patch.id, patch.rev);
    const loaded = await this.patchService.view(patch.runId, patch.id, patch.rev);
    const current = this.items().find(
      ({ patch: currentPatch }) => currentPatch.id === patch.id,
    )?.patch;
    if (loaded && current && loaded.rev >= current.rev) {
      this.views.update((views) => ({ ...views, [patch.id]: loaded }));
      this.viewFailed.update((failed) => {
        const next = new Set(failed);
        next.delete(patch.id);
        return next;
      });
      this.failedViewRevs.delete(patch.id);
    } else if (!loaded && current?.rev === patch.rev) {
      this.viewFailed.update((failed) => new Set(failed).add(patch.id));
      this.failedViewRevs.set(patch.id, patch.rev);
    }
    if (this.inFlight.get(patch.id) === patch.rev) this.inFlight.delete(patch.id);
  }

  /**
   * Only the states the design has no answer for get a line of their own.
   * Pending, kept and discarded are told apart by whether Keep / Discard are there.
   */
  statusNote(patch: PatchSummary): string | null {
    if (patch.status === 'running') return 'Working';
    if (patch.status === 'failed')
      return patch.journaled ? 'Failed, changes are on disk' : 'Failed';
    return null;
  }

  canDecide(patch: PatchSummary): boolean {
    return patch.status === 'pending' || (patch.status === 'failed' && patch.journaled === true);
  }

  /** Keep / Discard are shown while a decision is open and no discard conflict is being resolved. */
  showActions(patch: PatchSummary): boolean {
    return this.canDecide(patch) && !this.discardConflicts()[patch.id];
  }

  stepTitle(subtaskId: string): string {
    return (
      this.taskService
        .get(this.taskId() ?? '')
        ?.subTasks?.find((subtask) => subtask.id === subtaskId)?.title ?? subtaskId.slice(0, 8)
    );
  }

  attempt(patchId: string): number {
    return this.views()[patchId]?.attempt ?? 0;
  }

  /** "docs/note.md" -> { name: "note.md", dir: "docs/" }. A file at the root gets "./". */
  fileParts(path: string): { name: string; dir: string } {
    const parts = path.split(/[\\/]/);
    const name = parts.pop() || path;
    return { name, dir: parts.length ? `${parts.join('/')}/` : './' };
  }

  toggleFiles(patchId: string): void {
    this.expanded.update((expanded) => this.toggled(expanded, patchId));
  }

  toggleBubble(id: string): void {
    this.openBubbles.update((open) => {
      const next = new Set(open);
      if (!next.delete(id)) next.add(id);
      return next;
    });
  }

  private toggled(set: Set<string>, id: string): Set<string> {
    const next = new Set(set);
    if (next.has(id)) next.delete(id);
    else next.add(id);
    return next;
  }

  async keepPatch(runId: string, patchId: string): Promise<void> {
    if (!this.beginPatchAction(patchId)) return;
    try {
      const result = await this.patchService.apply(runId, patchId);
      if (result?.kind === 'conflict' || result?.kind === 'error') {
        this.patchErrors.update((errors) => ({ ...errors, [patchId]: result.message }));
      }
    } finally {
      this.endPatchAction(patchId);
    }
  }

  async discardPatch(runId: string, patchId: string, force = false): Promise<void> {
    if (!this.beginPatchAction(patchId)) return;
    try {
      const result = await this.patchService.discard(runId, patchId, force);
      if (result && 'kind' in result) {
        if (result.kind === 'conflict')
          this.discardConflicts.update((conflicts) => ({
            ...conflicts,
            [patchId]: result.message,
          }));
        else this.patchErrors.update((errors) => ({ ...errors, [patchId]: result.message }));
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
}
