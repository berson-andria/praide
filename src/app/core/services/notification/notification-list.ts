import { ChangeDetectionStrategy, Component, inject } from '@angular/core';
import { Notice, NoticeManager } from './notification.service';

/**
 * Renders every current notice as a small stack, bottom-right. Mount this ONCE for the whole
 * app (the app shell / root component) — not per feature, since NoticeManager is a singleton
 * and every report() anywhere in the app lands in the same list.
 *
 * A notice can have a title, a line of text, a progress bar (a running task), a button (Cancel,
 * Try again) and a close button. A running task has no close button: only its owner ends it.
 */
@Component({
  selector: 'notice-list',
  changeDetection: ChangeDetectionStrategy.OnPush,
  styles: `
    :host {
      position: fixed;
      right: var(--space-16);
      bottom: var(--space-32);
      display: flex;
      flex-direction: column;
      align-items: flex-end;
      gap: var(--space-8);
      z-index: 2000;
      pointer-events: none;
    }
    .notice {
      display: flex;
      align-items: flex-start;
      gap: var(--space-10);
      min-width: 240px;
      max-width: 380px;
      padding: var(--space-10) var(--space-12);
      border: 1px solid var(--color-border);
      border-left-width: 3px;
      border-radius: var(--radius-chip);
      background: var(--color-surface-raised);
      color: var(--color-text-primary);
      box-shadow: 0 4px 14px rgba(0, 0, 0, 0.28);
      pointer-events: auto;
      animation: notice-in 140ms ease-out;
    }
    /* a running task keeps one width, so its progress does not jitter as the text changes */
    .notice.task {
      width: 340px;
    }
    .notice.info {
      border-left-color: var(--color-action);
    }
    .notice.error {
      border-left-color: var(--color-error-fg);
    }
    .body {
      flex: 1;
      min-width: 0;
      display: flex;
      flex-direction: column;
      gap: var(--space-4);
    }
    .title {
      font-size: var(--font-size-ui);
      font-weight: var(--font-weight-medium);
    }
    .error .title {
      color: var(--color-error-fg);
    }
    .text {
      font-size: var(--font-size-ui);
      white-space: pre-line; /* withRecovery's ssh message has a blank line in it */
      overflow-wrap: anywhere;
    }
    .title + .text {
      color: var(--color-text-muted);
      font-size: var(--font-size-small);
    }
    .bar {
      height: 4px;
      margin-top: var(--space-4);
      border-radius: 2px;
      background: var(--color-border);
      overflow: hidden;
    }
    .bar__fill {
      height: 100%;
      background: var(--color-action);
      transition: width 160ms linear;
    }
    /* amount unknown: a bar that sweeps back and forth */
    .bar.indeterminate .bar__fill {
      width: 35%;
      animation: sweep 1.1s ease-in-out infinite;
    }
    .action,
    .close {
      flex: none;
      background: none;
      border: 0;
      color: inherit;
      font: inherit;
      cursor: pointer;
    }
    .action {
      padding: 0 var(--space-4);
      color: var(--color-action);
      font-size: var(--font-size-small);
      font-weight: var(--font-weight-medium);
    }
    .action:hover {
      text-decoration: underline;
    }
    .close {
      opacity: 0.6;
      padding: 0 var(--space-4);
    }
    .close:hover {
      opacity: 1;
    }
    @keyframes notice-in {
      from {
        opacity: 0;
        transform: translateY(6px);
      }
    }
    @keyframes sweep {
      0% {
        transform: translateX(-100%);
      }
      100% {
        transform: translateX(300%);
      }
    }
    @media (prefers-reduced-motion: reduce) {
      .notice {
        animation: none;
      }
      .bar__fill {
        transition: none;
      }
      .bar.indeterminate .bar__fill {
        width: 100%;
        opacity: 0.5;
        animation: none;
      }
    }
  `,
  template: `
    @for (n of notices.notices(); track n.id) {
      <div
        class="notice"
        [class.info]="n.kind === 'info'"
        [class.error]="n.kind === 'error'"
        [class.task]="!!n.task"
        [attr.role]="n.kind === 'error' ? 'alert' : 'status'"
      >
        <div class="body">
          @if (n.title) {
            <span class="title">{{ n.title }}</span>
          }
          @if (n.text) {
            <span class="text">{{ n.text }}</span>
          }
          @if (n.task; as task) {
            <div
              class="bar"
              role="progressbar"
              [class.indeterminate]="task.progress === null"
              [attr.aria-label]="n.title ?? 'Progress'"
              [attr.aria-valuemin]="0"
              [attr.aria-valuemax]="100"
              [attr.aria-valuenow]="percent(task.progress)"
            >
              <div class="bar__fill" [style.width.%]="percent(task.progress)"></div>
            </div>
          }
        </div>
        @if (n.action; as action) {
          <button type="button" class="action" (click)="run(n)">{{ action.label }}</button>
        }
        @if (n.closable) {
          <button type="button" class="close" (click)="notices.dismiss(n.id)" aria-label="Dismiss">
            ✕
          </button>
        }
      </div>
    }
  `,
})
export class NoticeList {
  protected readonly notices = inject(NoticeManager);

  protected percent(progress: number | null): number | null {
    return progress === null ? null : Math.round(progress * 100);
  }

  /** Cancel on a running task leaves the notice to its owner; on a finished one (Try again) it closes. */
  protected run(n: Notice): void {
    n.action?.run();
    if (!n.task && !n.action?.keepOpen) this.notices.dismiss(n.id);
  }
}
