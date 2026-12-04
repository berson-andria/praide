import { Injectable, computed, signal } from '@angular/core';

export type NoticeKind = 'error' | 'info';

export interface Notice {
  id: number;
  kind: NoticeKind;
  text: string;
  /** A first line in stronger type. */
  title?: string;
  /** False while a task runs: only the code that started it can end it. */
  closable: boolean;
  /** Present while a task runs. `progress` is 0 to 1, or null while the amount is unknown. */
  task?: { progress: number | null };
  /** A button on the notice (Cancel, Try again). On a finished notice, pressing it also dismisses the notice. */
  action?: NoticeAction;
}

export interface NoticeAction {
  label: string;
  run: () => void;
  keepOpen?: boolean;
}

/**
 * Anything shaped like this can be reported directly — GitResult qualifies structurally, and so
 * does any other result object with at least these two fields. This service never imports
 * GitService or any feature-specific result type: that's what makes it reusable outside git.
 */
export interface ActionOutcome {
  ok: boolean;
  error?: string;
}

export interface NoticeOptions {
  title?: string;
  action?: NoticeAction;
  persistent?: boolean;
}

export interface TaskOptions {
  title: string;
  text?: string;
  /** 0 to 1. Leave out while the amount of work is unknown. */
  progress?: number | null;
  action?: NoticeAction;
}

export interface TaskUpdate {
  text?: string;
  progress?: number | null;
  /** `null` removes the button (for example after Cancel was pressed). */
  action?: NoticeAction | null;
}

/** The handle of a running task. Once it has ended, every method does nothing. */
export interface NoticeTask {
  readonly id: number;
  update(patch: TaskUpdate): void;
  /** Ends the task with a message that disappears by itself, like `info()`. */
  done(text: string): void;
  /** Ends the task with an error that stays until dismissed. The title stays; `action` is for "Try again". */
  fail(text: string, action?: NoticeAction): void;
  /** Ends the task without a message (it was cancelled). */
  close(): void;
}

const AUTO_DISMISS_MS = 4000;

/**
 * App-wide notice/toast service: a singleton any feature calls directly. Three behaviours:
 *
 *   info()   disappears by itself after 4 seconds; the user can also close it.
 *   error()  stays until the user closes it.
 *   task()   for work that takes a while (an install): shows progress, cannot be closed by the
 *            user, and is ended by the code that started it — into a short "done" message, an
 *            error that stays, or nothing at all.
 *
 * `notices()` is every notice currently visible, oldest first — render it as a toast stack
 * anywhere once (e.g. in the app shell). `latest()` is for a surface that only ever shows one
 * line, such as an inline status strip under a specific control.
 *
 * report()/info()/error() keep the same names GitNoticeManager had, so pipelines that already
 * call `ctx.notices.report(result, 'Done.')` need no change beyond injecting this instead.
 */
@Injectable({ providedIn: 'root' })
export class NoticeManager {
  private nextId = 1;
  private readonly timers = new Map<number, ReturnType<typeof setTimeout>>();

  readonly notices = signal<Notice[]>([]);
  readonly latest = computed<Notice | null>(() => this.notices().at(-1) ?? null);

  /**
   * Shows the error from a failed outcome, or `success` (auto-dismissed) when it worked.
   * Shows nothing on a silent success (no `success` given) — unlike the old GitNoticeManager,
   * this never clears other notices, since a global service may be showing several at once for
   * entirely unrelated things.
   */
  report(outcome: ActionOutcome, success?: string): void {
    if (!outcome.ok) {
      this.error(outcome.error || 'Something went wrong.');
      return;
    }
    if (success) this.info(success);
  }

  /** Shows a message that disappears by itself after 4 seconds. Returns its id, for an early dismiss(). */
  info(text: string, options: NoticeOptions = {}): number {
    const { persistent = false, ...noticeOptions } = options;
    const id = this.add({ kind: 'info', text, closable: true, ...noticeOptions });
    if (!persistent) this.schedule(id, AUTO_DISMISS_MS);
    return id;
  }

  /** Shows an error that stays until dismissed. */
  error(text: string, options: NoticeOptions = {}): number {
    return this.add({ kind: 'error', text, closable: true, ...options });
  }

  /**
   * Starts a notice for work that takes a while. It stays, with its progress, until the returned
   * handle ends it. The user cannot close it, so a running install is always visible.
   */
  task(options: TaskOptions): NoticeTask {
    const id = this.add({
      kind: 'info',
      title: options.title,
      text: options.text ?? '',
      closable: false,
      task: { progress: clamp(options.progress ?? null) },
      action: options.action,
    });
    let ended = false;
    const live = () => !ended && this.notices().some((n) => n.id === id);

    return {
      id,
      update: (update) => {
        if (!live()) return;
        const patch: Partial<Notice> = {};
        if (update.text !== undefined) patch.text = update.text;
        if (update.progress !== undefined) patch.task = { progress: clamp(update.progress) };
        if (update.action !== undefined) patch.action = update.action ?? undefined;
        this.patch(id, patch);
      },
      done: (text) => {
        if (!live()) return;
        ended = true;
        this.patch(id, {
          kind: 'info',
          title: undefined,
          text,
          closable: true,
          task: undefined,
          action: undefined,
        });
        this.schedule(id, AUTO_DISMISS_MS);
      },
      fail: (text, action) => {
        if (!live()) return;
        ended = true;
        this.patch(id, { kind: 'error', text, closable: true, task: undefined, action });
      },
      close: () => {
        if (ended) return;
        ended = true;
        this.dismiss(id);
      },
    };
  }

  /** Removes one notice before its timer would have (or an error, which has none). */
  dismiss(id: number): void {
    clearTimeout(this.timers.get(id));
    this.timers.delete(id);
    this.notices.update((list) => list.filter((n) => n.id !== id));
  }

  /** Removes everything currently shown, except tasks that are still running: their code ends them. */
  clear(): void {
    for (const n of this.notices()) {
      if (n.task) continue;
      clearTimeout(this.timers.get(n.id));
      this.timers.delete(n.id);
    }
    this.notices.update((list) => list.filter((n) => n.task));
  }

  private add(notice: Omit<Notice, 'id'>): number {
    const id = this.nextId++;
    this.notices.update((list) => [...list, { id, ...notice }]);
    return id;
  }

  private patch(id: number, patch: Partial<Notice>): void {
    this.notices.update((list) => list.map((n) => (n.id === id ? { ...n, ...patch } : n)));
  }

  private schedule(id: number, ms: number): void {
    clearTimeout(this.timers.get(id));
    this.timers.set(id, setTimeout(() => this.dismiss(id), ms));
  }
}

function clamp(progress: number | null): number | null {
  return progress === null ? null : Math.min(1, Math.max(0, progress));
}
