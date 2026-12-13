import {
  ApplicationRef,
  ChangeDetectionStrategy,
  Component,
  computed,
  effect,
  ElementRef,
  inject,
  input,
  output,
  signal,
  untracked,
} from '@angular/core';
import { NgTemplateOutlet } from '@angular/common';
import { NgIcon, provideIcons } from '@ng-icons/core';
import { ask } from '@tauri-apps/plugin-dialog';
import {
  lucideArrowUp,
  lucideCheck,
  lucideLink,
  lucideListPlus,
  lucideLock,
  lucideNotebook,
  lucidePaperclip,
  lucidePanelRight,
  lucidePlay,
  lucidePlus,
  lucideX,
} from '@ng-icons/lucide';
import { TaskAction, TaskService, type TaskItem } from '../task.service';
import { NoteService } from '../../notes/note.service';
import { LayoutService } from '../../../core/services/layout.service';
import { WorkflowService } from '../../../core/services/runs/workflow.service';
import { RunService } from '../../../core/services/runs/run.service';
import { PatchService } from '../../../core/services/patches/patch.service';
import type { RunFeedback } from '../../../shared/models/agent.model';
import { NodeStore } from '../../../core/store/node.store';
import { AutoExpandDirective } from '../../../shared/directives/auto-expand';
import { ResizeHandle } from '../../../shared/components/resize-handle/resize-handle';
import { FileIcon } from '../../../shared/components/file-icon';

/**
 * brief: the task has not started. The composer sits in the middle and holds the whole brief.
 * run:   the task is (or was) executing. Title goes to the header, the run stream takes the
 *        main column, the composer becomes the feedback input and the brief moves to the aside.
 */
type TaskPhase = 'brief' | 'run';

/** Statuses that still show the brief. Anything else is treated as a run. */
const BRIEF_STATUSES: ReadonlySet<TaskItem['status']> = new Set<TaskItem['status']>([
  'ready',
  'blocked',
]);

type ViewTransitionDocument = Document & {
  startViewTransition?: (update: () => Promise<void> | void) => {
    ready: Promise<void>;
    finished: Promise<void>;
  };
};

@Component({
  selector: 'app-task-view',
  templateUrl: './task-view.html',
  styleUrl: './task-view.scss',
  imports: [AutoExpandDirective, NgIcon, NgTemplateOutlet, ResizeHandle, FileIcon],
  providers: [
    provideIcons({
      lucideArrowUp,
      lucideCheck,
      lucideLink,
      lucideListPlus,
      lucideLock,
      lucideNotebook,
      lucidePaperclip,
      lucidePanelRight,
      lucidePlay,
      lucidePlus,
      lucideX,
    }),
  ],
  standalone: true,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class TaskView {
  private readonly host = inject<ElementRef<HTMLElement>>(ElementRef);
  private readonly appRef = inject(ApplicationRef);
  private readonly noteService = inject(NoteService);
  private readonly layoutService = inject(LayoutService);
  readonly taskService = inject(TaskService);
  readonly workflow = inject(WorkflowService);
  private readonly runService = inject(RunService);
  private readonly patchService = inject(PatchService);
  readonly nodeStore = inject(NodeStore);

  /* ---------- Inputs / outputs ---------- */
  readonly taskInput = input<TaskItem | null>(null, { alias: 'task' });
  readonly taskId = input<string | undefined>();
  /** Optional: file paths worth anchoring (e.g. file names found in the title). */
  readonly suggestedPaths = input<string[]>([]);
  /** Feedback output is retained for compatibility; the parent does not bind it. */
  readonly feedback = output<string>();
  readonly trustWorkflow = output<void>();

  /* ---------- Layout state ---------- */
  protected readonly mainWidth = signal<number | null>(null);
  protected readonly asideCollapsed = signal(false);
  protected readonly minColumnWidth = 240;
  protected readonly maxMainWidth = () => {
    const width = this.host.nativeElement.querySelector('.run')?.clientWidth ?? 0;
    return Math.max(this.minColumnWidth, width - this.minColumnWidth);
  };

  /* ---------- Task ---------- */
  readonly task = computed(() => {
    const id = this.taskId();
    return id
      ? (this.taskService.get(id) ?? null)
      : (this.taskInput() ?? this.taskService.selectedTask());
  });
  readonly hasPatches = computed(() => {
    const task = this.task();
    return !!task && (
      this.patchService.all().some((patch) => patch.taskId === task.id) ||
      (this.plan()?.patchCount ?? 0) > 0
    );
  });
  readonly phase = computed<TaskPhase>(() => {
    const task = this.task();
    return !task || (BRIEF_STATUSES.has(task.status) && !this.hasPatches()) ? 'brief' : 'run';
  });
  readonly locked = computed(() => this.task()?.status === 'running');
  readonly plan = computed(() => {
    const t = this.task();
    return t ? this.runService.planOf(t.id) : undefined;
  });
  readonly frontBlocker = computed<string | null>(() => {
    const t = this.task();
    return t ? this.runService.startBlocker(t) : 'Task not found.';
  });
  readonly sending = signal(false);
  readonly replyError = signal<string | null>(null);
  readonly lastPatchUndecided = computed<boolean>(() => {
    const patch = this.plan()?.lastPatch;
    return !!patch && (patch.status === 'pending' || (patch.status === 'failed' && patch.journaled === true));
  });
  readonly discardRerunAction = computed<string | null>(() =>
    this.plan()?.stale === true && this.lastPatchUndecided()
      ? 'Discard the response and rerun the task'
      : null,
  );
  readonly canDiscardRerun = computed(() =>
    this.discardRerunAction() !== null && this.frontBlocker() === null && !this.sending(),
  );
  readonly startReason = computed(() => {
    const t = this.task();
    return t ? this.runService.runDisabledReason(t) : null;
  });
  readonly canStart = computed(() => {
    const task = this.task();
    return !!task &&
      this.taskService.canStart(task.id) &&
      this.runService.canRun(task) &&
      task.status !== 'running';
  });
  readonly workflowLocked = computed(
    () => this.workflow.trustState() === 'changed' || this.workflow.trustState() === 'unreviewed',
  );
  readonly canSendFeedback = computed(() =>
    this.plan()?.feedback.allowed === true && this.frontBlocker() === null && !this.sending(),
  );
  readonly feedbackPlaceholder = computed(() => {
    if (this.canSendFeedback()) return 'Send feedback to the agent';
    return this.plan()?.feedback.blocker?.message ?? this.frontBlocker() ?? 'Checking…';
  });
  readonly runAction = computed<string | null>(() => {
    const plan = this.plan();
    if (!plan?.run.allowed) return null;
    switch (plan.run.kind) {
      case 'retry': return 'Retry';
      case 'resume': return 'Resume';
      case 'taskChanged': return 'Run with updated task';
      default: return null;
    }
  });
  readonly canRunAction = computed(() =>
    this.runAction() !== null && this.frontBlocker() === null && !this.sending(),
  );

  /* ---------- Drafts and pickers ---------- */
  private readonly descriptionDraft = signal<{ taskId: string; value: string } | null>(null);
  readonly feedbackDraft = signal('');
  private readonly planTaskId = computed(() => this.task()?.id);

  constructor() {
    effect(() => {
      const id = this.planTaskId();
      untracked(() => {
        this.feedbackDraft.set('');
        this.replyError.set(null);
        if (id !== undefined) {
          void this.runService.refreshPlan(id);
          void this.patchService.refreshTask(id);
        }
      });
    });
  }
  readonly showSubtaskInput = signal(false);
  readonly subtaskDraft = signal('');
  readonly showDependencyPicker = signal(false);
  readonly dependencySearch = signal('');

  readonly hasDescriptionChanges = computed(() => {
    const task = this.task();
    const draft = this.descriptionDraft();
    return !!task && draft?.taskId === task.id && draft.value !== (task.description ?? '');
  });

  /* ---------- Derived context ---------- */
  readonly linkedNotes = computed(() => {
    const ids = this.task()?.linkedNoteIds ?? [];
    return this.noteService.notes().filter((note) => ids.includes(note.id));
  });
  readonly dependency = computed(() => {
    const id = this.task()?.dependsOn;
    return id ? (this.taskService.get(id) ?? null) : null;
  });
  readonly suggestions = computed(() => {
    const anchored = new Set((this.task()?.anchors ?? []).map((a) => a.path));
    return this.suggestedPaths().filter((path) => !anchored.has(path));
  });
  readonly dependencyCandidates = computed(() => {
    const task = this.task();
    return this.taskService
      .tasks()
      .filter((candidate) => candidate.id !== task?.id && candidate.id !== task?.dependsOn);
  });
  readonly filteredDependencyCandidates = computed(() => {
    const query = this.dependencySearch().trim().toLowerCase();
    const candidates = this.dependencyCandidates();
    return query
      ? candidates.filter(
          (c) => c.title.toLowerCase().includes(query) || c.id.toLowerCase().includes(query),
        )
      : candidates;
  });

  /* ---------- Layout actions ---------- */
  toggleAside(): void {
    this.mainWidth.set(null);
    this.asideCollapsed.update((v) => !v);
  }

  /* ---------- The moving composer ---------- */

  /**
   * Runs a state change inside a View Transition so the title and composer (both carry a
   * view-transition-name) glide from their brief position to their run position, and back.
   * Falls back to a plain update where the API is missing or motion is reduced.
   */
  protected async morph(change: () => Promise<unknown>): Promise<void> {
    const doc = document as ViewTransitionDocument;
    const reduceMotion = matchMedia('(prefers-reduced-motion: reduce)').matches;
    if (!doc.startViewTransition || reduceMotion) {
      await change();
      return;
    }
    const transition = doc.startViewTransition(async () => {
      await change();
      this.appRef.tick(); // render the new phase before the browser captures the "new" state
    });
    transition.ready.then(() => this.tuneTransition()).catch(() => undefined);
    await transition.finished.catch(() => undefined);
  }

  private tuneTransition(): void {
    for (const animation of document.documentElement.getAnimations()) {
      const effect = animation.effect as KeyframeEffect | null;
      if (effect?.pseudoElement?.startsWith('::view-transition-group(task-')) {
        effect.updateTiming({ duration: 380, easing: 'cubic-bezier(0.2, 0.8, 0.2, 1)' });
      }
    }
  }

  /* ---------- Task actions ---------- */
  async updateTitle(title: string): Promise<void> {
    const task = this.task();
    if (task && title.trim()) await this.taskService.edit(task.id, { title: title.trim() });
  }

  async start(): Promise<void> {
    const task = this.task();
    if (!task || !this.canStart() || this.workflowLocked()) return;
    await this.commitDescription();
    await this.morph(() => this.taskService.perform(task, 'run'));
    queueMicrotask(() =>
      this.host.nativeElement.querySelector<HTMLTextAreaElement>('.feedback__text')?.focus(),
    );
  }

  async perform(action: TaskAction): Promise<void> {
    const task = this.task();
    if (task) await this.morph(() => this.taskService.perform(task, action));
  }

  async completeTask(): Promise<void> {
    const task = this.task();
    if (task) await this.morph(() => this.taskService.complete(task.id));
  }

  async sendFeedback(): Promise<void> {
    const text = this.feedbackDraft();
    if (!text.trim() || !this.canSendFeedback()) return;
    if (await this.begin({ text })) this.feedbackDraft.set('');
  }

  async runAgain(): Promise<void> {
    if (!this.canRunAction()) return;
    await this.begin();
  }

  protected async confirmDiscardRerun(): Promise<boolean> {
    try {
      return await ask(
        "The latest response hasn't been kept or discarded. Rerunning will discard it, undo its changes, and run the task again with your edits.",
        {
          title: 'Rerun the task',
          kind: 'warning',
          okLabel: 'Discard and rerun',
          cancelLabel: 'Cancel',
        },
      );
    } catch (error) {
      this.replyError.set(error instanceof Error ? error.message : String(error));
      return false;
    }
  }

  async discardAndRerun(): Promise<void> {
    if (!this.canDiscardRerun()) return;
    const patch = this.plan()?.lastPatch;
    if (!patch) return;
    if (!(await this.confirmDiscardRerun())) return;

    this.sending.set(true);
    this.replyError.set(null);
    try {
      const task = this.task();
      if (!task) return;
      const runId = this.patchService.all().find(
        (entry) => entry.id === patch.id && entry.taskId === task.id,
      )?.runId ?? this.runService.lastRunId(task);
      if (!runId) {
        this.replyError.set('Could not find the latest response. Try again.');
        return;
      }

      const result = await this.patchService.discard(runId, patch.id, false);
      if (result === undefined) return;
      if ('kind' in result) {
        if (result.kind === 'conflict' || result.kind === 'error') this.replyError.set(result.message);
        return;
      }
      await this.startRun();
    } finally {
      this.sending.set(false);
    }
  }

  onFeedbackEnter(event: Event): void {
    const keyEvent = event as KeyboardEvent;
    if (keyEvent.shiftKey || keyEvent.isComposing) return;
    keyEvent.preventDefault();
    void this.sendFeedback();
  }

  private async begin(feedback?: RunFeedback): Promise<boolean> {
    if (this.sending()) return false;
    this.sending.set(true);
    this.replyError.set(null);
    try {
      return await this.startRun(feedback);
    } finally {
      this.sending.set(false);
    }
  }

  private async startRun(feedback?: RunFeedback): Promise<boolean> {
    const task = this.task();
    if (!task) return false;
    const result = await this.runService.run(task.id, feedback);
    if (result?.kind === 'started') return true;
    if (result?.kind === 'trust-required') {
      this.replyError.set("Review this project's workflows in Settings first.");
    } else if (result?.kind === 'choice-required') {
      this.replyError.set('Choose a workflow source in Settings first.');
    }
    return false;
  }

  /* ---------- Description ---------- */
  setDescriptionDraft(taskId: string, value: string): void {
    this.descriptionDraft.set({ taskId, value });
  }

  /** Saved on blur and before Start. There is no Save / Cancel row. */
  async commitDescription(): Promise<void> {
    const task = this.task();
    const draft = this.descriptionDraft();
    if (!task || !draft || draft.taskId !== task.id || !this.hasDescriptionChanges()) return;
    await this.taskService.edit(task.id, { description: draft.value });
    this.descriptionDraft.set(null);
  }

  /* ---------- Anchors ---------- */
  async attachLinkedItem(): Promise<void> {
    const task = this.task();
    if (!task) return;
    const selected = await this.layoutService.openAnchor({ kind: 'task', id: task.id });
    if (!selected) return;
    if (selected.kind === 'file') await this.addFileAnchor(selected.path);
    else if (selected.kind === 'note') await this.taskService.addLinkedNote(task.id, selected.id);
  }

  async addFileAnchor(path: string): Promise<void> {
    const task = this.task();
    if (!task) return;
    const anchors = task.anchors ?? [];
    if (anchors.some((a) => a.path === path)) return;
    await this.taskService.setAnchors(task.id, [...anchors, { kind: 'file', path }]);
  }

  async removeAnchor(index: number): Promise<void> {
    const task = this.task();
    if (!task) return;
    const anchors = (task.anchors ?? []).filter((_, i) => i !== index);
    await this.taskService.setAnchors(task.id, anchors);
  }

  /** Needs TaskService.removeLinkedNote(taskId, noteId). Add it next to addLinkedNote. */
  async removeLinkedNote(noteId: string): Promise<void> {
    const task = this.task();
    if (task) await this.taskService.removeLinkedNote(task.id, noteId);
  }

  /* ---------- Dependency ---------- */
  toggleDependencyPicker(): void {
    const opening = !this.showDependencyPicker();
    this.showDependencyPicker.set(opening);
    if (opening) this.dependencySearch.set('');
  }

  closeDependencyPickerOnBlur(event: FocusEvent): void {
    const area = event.currentTarget;
    const next = event.relatedTarget;
    if (area instanceof HTMLElement && next instanceof Node && area.contains(next)) return;
    this.showDependencyPicker.set(false);
  }

  async setDependency(taskId: string, dependsOn: string | null): Promise<void> {
    const updated = await this.taskService.setDependency(taskId, dependsOn);
    if (!updated) return;
    this.showDependencyPicker.set(false);
    this.dependencySearch.set('');
  }

  /* ---------- Subtasks ---------- */
  toggleSubtaskInput(): void {
    const opening = !this.showSubtaskInput();
    this.showSubtaskInput.set(opening);
    if (!opening) this.subtaskDraft.set('');
  }

  async addSubtask(taskId: string): Promise<void> {
    const title = this.subtaskDraft().trim();
    if (!title) return;
    const updated = await this.taskService.addSubTask(taskId, { title });
    if (!updated) return;
    this.subtaskDraft.set('');
    this.showSubtaskInput.set(false);
  }

  /* ---------- Labels ---------- */
  statusLabel(status: TaskItem['status']): string {
    return status === 'completed'
      ? 'Done'
      : status === 'needs_review'
        ? 'Needs review'
        : status[0].toUpperCase() + status.slice(1);
  }

  availabilityLabel(task: TaskItem): string {
    switch (task.status) {
      case 'completed':
        return 'Completed';
      case 'running':
        return 'Currently in progress';
      case 'blocked':
        return 'Waiting on dependency';
      case 'failed':
        return 'Failed. Retry or send feedback';
      case 'needs_review':
        return 'Ready for your review';
      default:
        return 'Ready to work';
    }
  }

  fileName(path: string): string {
    return path.split(/[\\/]/).pop() ?? path;
  }

  noteTitle(note: { content: string }): string {
    const line = note.content.trim().split('\n')[0] ?? '';
    return line.length > 36 ? `${line.slice(0, 36)}…` : line || 'Untitled note';
  }
}
