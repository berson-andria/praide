import { ChangeDetectionStrategy, Component, computed, input, output } from '@angular/core';
import { GitUnavailableReason } from '../../../feature/git/services/git.service';

/**
 * Every sentence this component can show, keyed by reason.
 * - title / description: the full variant (sidebar, the one surface that offers actions).
 * - hint: the compact variant (passive surfaces). Always a full sentence, never a fragment,
 *   so the panel doesn't look broken or cut off.
 */
const COPY: Record<GitUnavailableReason, { title: string; description: string; hint: string }> = {
  'no-folder': {
    title: 'No folder open',
    description:
      'Open a folder to see its changes, or clone a repository to start from an existing project.',
    hint: 'No folder is open, so there are no commits or branches to show.',
  },
  'no-repo': {
    title: "This folder isn't a Git repository",
    description:
      'Initialize a repository to start tracking changes, or open a folder that already has one.',
    hint: "This folder isn't a Git repository yet, so there is no history to show.",
  },
  error: {
    title: "Git isn't working here",
    description:
      'Git could not be run. Check that it is installed and available on your PATH, then reopen the folder.',
    hint: 'Git could not be run, so there is no history to show.',
  },
};

/**
 * The one empty state for every Git surface.
 *
 * - `full`    : title, explanation and actions. Use it in ONE place (the sidebar).
 * - `compact` : a short paragraph that points to the sidebar. Use it everywhere else.
 *
 * It injects nothing. Hosts decide what each output does.
 * Replaces `NoRepository` (git-no-repository) and `NoOpenFolder` (git-no-folder).
 */
@Component({
  selector: 'git-unavailable',
  changeDetection: ChangeDetectionStrategy.OnPush,
  host: { '[class]': '"v-" + variant()' },
  template: `
    @if (variant() === 'compact') {
      <p class="s">
        {{ copy().hint }}
        @if (reason() !== 'error') {
          <button class="link" type="button" (click)="openSourceControl.emit()">
            Go to Source Control
          </button>
        }
      </p>
    } @else {
      <div class="m">
        <!-- <div class="title">{{ copy().title }}</div> -->
        <div class="s">{{ copy().description }}</div>

        @switch (reason()) {
          @case ('no-folder') {
            <button class="btn-action full_width" type="button" (click)="openFolder.emit()">
              Open Folder
            </button>
            <button class="btn-primary full_width" type="button" (click)="clone.emit()">
              Clone Repository
            </button>
          }
          @case ('no-repo') {
            <button
              class="btn-action full_width"
              type="button"
              [disabled]="busy()"
              (click)="initialize.emit()"
            >
              Initialize repository
            </button>
            <button class="btn-primary full_width" type="button" (click)="openFolder.emit()">
              Choose another folder
            </button>
          }
          @case ('error') {
            @if (message()) {
              <div class="s detail">{{ message() }}</div>
            }
          }
        }
      </div>
    }
  `,
  styles: `
    :host {
      display: block;
      width: 100%;
      height: 100%;
    }
    :host(.v-compact) {
      display: flex;
      align-items: center;
      justify-content: center;
      padding: 16px 24px;
    }
    .m {
      height: 100%;
      display: flex;
      flex-direction: column;
      gap: var(--space-6);
      padding: 0 var(--space-10);
      margin: var(--space-24) auto;
    }
    .title {
      font-size: 15px;
      font-weight: 600;
    }
    .s {
      margin: 0 0 var(--space-6);
      color: var(--color-text-secondary);
      font-size: 12px;
      line-height: 1.55;
    }
    .detail {
      font-family: var(--font-mono, monospace);
      font-size: 11px;
      word-break: break-word;
    }
    button.full_width {
      max-width: 300px;
    }
    .link {
      background: none;
      border: 0;
      padding: 0;
      font: inherit;
      color: var(--color-status-running);
      cursor: pointer;
      text-decoration: underline;
      text-underline-offset: 2px;
    }
    .link:focus-visible {
      outline: 1px solid currentColor;
      outline-offset: 2px;
    }
  `,
})
export class GitUnavailable {
  readonly reason = input<GitUnavailableReason>('no-repo');
  readonly variant = input<'full' | 'compact'>('full');
  /** Git's own error text, shown under the explanation when `reason === 'error'`. */
  readonly message = input<string | null>(null);
  /** Disables Initialize while a mutation is running (`GitService.busy`). */
  readonly busy = input(false);

  readonly initialize = output<void>();
  readonly openFolder = output<void>();
  readonly clone = output<void>();
  readonly openSourceControl = output<void>();

  protected readonly copy = computed(() => COPY[this.reason()]);
}
