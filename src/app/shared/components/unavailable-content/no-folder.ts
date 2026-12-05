import { ChangeDetectionStrategy, Component, computed, inject, input, output } from '@angular/core';
import { EditorCommands } from '../../../feature/editor/editor.commands';

export type NoFolderFeature = 'explorer' | 'tasks' | 'notes';

/** One place for the wording, so every sidebar section says the same thing the same way. */
const COPY: Record<NoFolderFeature, { title: string; description: string; clone: boolean }> = {
  explorer: {
    title: 'No folder open',
    description:
      'Open a folder to browse and edit its files, or clone a repository to start from an existing project.',
    clone: true,
  },
  tasks: {
    title: 'Tasks need a folder',
    description:
      'Tasks are saved inside your project folder, next to your code. Open a folder to create tasks and run workflows on them.',
    clone: false,
  },
  notes: {
    title: 'Notes need a folder',
    description:
      'Notes are saved inside your project folder and can be linked to files and tasks. Open a folder to start capturing them.',
    clone: false,
  },
};

/**
 * Empty state for sidebar sections that cannot work without an open folder.
 * Each section is its own rail tab, so only one is visible at a time and each may offer
 * the action itself. Do not use it next to another surface that shows the same action.
 *
 * "Open Folder" is handled here. "Clone Repository" depends on the host (it needs a target
 * directory), so the host handles `(clone)`. The button only appears where `clone` is true.
 */
@Component({
  selector: 'no-folder',
  changeDetection: ChangeDetectionStrategy.OnPush,
  template: `
    <div class="m">
      <!-- <div class="title">{{ copy().title }}</div> -->
      <div class="s">{{ copy().description }}</div>
      <button class="btn-action full_width" type="button" (click)="commands.openFolder()">
        Open Folder
      </button>
      @if (copy().clone) {
        <button class="btn-primary full_width" type="button" (click)="clone.emit()">
          Clone Repository
        </button>
      }
    </div>
  `,
  styles: `
    :host {
      display: block;
      width: 100%;
      flex: 1;
      min-height: 0;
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
    button.full_width {
      max-width: 300px;
    }
  `,
})
export class NoFolder {
  protected readonly commands = inject(EditorCommands);
  readonly feature = input.required<NoFolderFeature>();
  readonly clone = output<void>();
  protected readonly copy = computed(() => COPY[this.feature()]);
}
