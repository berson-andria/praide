import {
  ChangeDetectionStrategy,
  Component,
  computed,
  effect,
  inject,
  input,
  output,
  signal,
  untracked,
} from '@angular/core';
import { NgIcon, provideIcons } from '@ng-icons/core';
import { lucideTrash } from '@ng-icons/lucide';
import { PatchSummary, RunRecord } from '../../shared/models/agent.model';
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

  readonly patches = signal<PatchSummary[] | null>(null);
  readonly patchFiles = signal<Record<string, string[]>>({});
  readonly expandedPatchFiles = signal<Set<string>>(new Set());

  readonly pendingPatches = computed(
    () => this.patches()?.filter((p) => p.status === 'pending').length,
  );

  private loadSeq = 0;
  readonly state = computed<RunState>(() => {
    const r = this.run();
    if (!r.outcome && !r.endedAt) return 'running';
    return (r.outcome as RunState) ?? 'needs_review';
  });
  private readonly runEnd = computed(() => {
    return this.state() !== 'running';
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
    effect(async () => {
      if (this.runEnd()) {
        await this.patchService.refresh();
        const runId = this.run().runId;
        this.patches.set(this.patchService.forRun(this.run().runId)());
        this.patchFiles.set({});
        this.expandedPatchFiles.set(new Set());

        const live = untracked(() => this.patches()!).filter((p) => p.status !== 'discarded');
        void this.collectFiles(
          runId,
          live.map((p) => p.id),
        );
      }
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
