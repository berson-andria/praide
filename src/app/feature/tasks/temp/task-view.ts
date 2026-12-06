import {
  ApplicationRef,
  ChangeDetectionStrategy,
  Component,
  computed,
  ElementRef,
  inject,
  input,
  output,
  signal,
} from '@angular/core';
import { NgTemplateOutlet } from '@angular/common';
import { NgIcon, provideIcons } from '@ng-icons/core';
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
  lucideRefreshCw,
  lucideRotateCcw,
  lucideUndo2,
  lucideX,
} from '@ng-icons/lucide';
import { TaskAction, TaskService, type TaskItem } from '../task.service';
import { NoteService } from '../../notes/note.service';
import { LayoutService } from '../../../core/services/layout.service';
import { WorkflowService } from '../../../core/services/runs/workflow.service';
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
      lucideRefreshCw,
      lucideRotateCcw,
      lucideUndo2,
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
  readonly nodeStore = inject(NodeStore);

  /* ---------- Inputs / outputs ---------- */
  readonly taskInput = input<TaskItem | null>(null, { alias: 'task' });
  readonly taskId = input<string | undefined>();
  /** Optional: file paths worth anchoring (e.g. file names found in the title). */
  readonly suggestedPaths = input<string[]>([]);
  /** Feedback typed in the run composer. The run interface is not wired yet. */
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
  readonly phase = computed<TaskPhase>(() => {
    const task = this.task();
    return !task || BRIEF_STATUSES.has(task.status) ? 'brief' : 'run';
  });
  readonly locked = computed(() => this.task()?.status === 'running');
  readonly canStart = computed(() => {
    const task = this.task();
    return !!task && this.taskService.canStart(task.id) && task.status !== 'running';
  });
  readonly workflowLocked = computed(
    () => this.workflow.trustState() === 'changed' || this.workflow.trustState() === 'unreviewed',
  );
  readonly canSendFeedback = computed(() => this.task()?.status !== 'completed');

  /* ---------- Drafts and pickers ---------- */
  private readonly descriptionDraft = signal<{ taskId: string; value: string } | null>(null);
  readonly feedbackDraft = signal('');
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

  sendFeedback(): void {
    const text = this.feedbackDraft().trim();
    if (!text || !this.canSendFeedback()) return;
    this.feedback.emit(text);
    this.feedbackDraft.set('');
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
