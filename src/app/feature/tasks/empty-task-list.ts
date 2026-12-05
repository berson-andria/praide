import { Component, inject } from '@angular/core';
import { DialogService } from '../../core/services/dialog/dialog.service';
import { NewTask } from './new/new-task';

@Component({
  selector: 'empty-task-list',
  template: `
    <div class="empty-state">
      <div class="empty-state__content">
        <button class="btn-action empty-state__button" type="button" (click)="createTask()">
          New task
        </button>
        <!-- <button
          class="btn-primary empty-state__button empty-state__button--secondary"
          type="button"
        >
          Plan in Chat
        </button> -->
      </div>
    </div>
  `,
  styles: `
    :host {
      flex: 1;
      min-height: 0;
      overflow: hidden;
      display: flex;
    }

    .empty-state {
      flex: 1;
      overflow: hidden;
      margin-top: var(--space-6);
    }

    .empty-state__content {
      text-align: center;
      margin: auto;
      max-width: 300px;
    }
    .empty-state__button {
      width: 100%;
      border-radius: var(--radius-control);
    }

    .empty-state__button--secondary {
      margin-top: var(--space-8);
    }
  `,
})
export class EmptyTaskList {
  private readonly dialogService = inject(DialogService);

  createTask(): void {
    this.dialogService.open(NewTask, { width: 'min(92vw, 560px)' });
  }
}
