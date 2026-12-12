import { Component, effect, inject, signal } from '@angular/core';
import { NgIcon, provideIcons } from '@ng-icons/core';
import { lucideBoneFracture } from '@ng-icons/lucide';
import { WorkflowService } from '../../../core/services/runs/workflow.service';
import { TitleCasePipe } from '@angular/common';
import { DialogRef } from '@angular/cdk/dialog';

export type NoEntryResult = { kind: 'local'; entryPath: string };

@Component({
  template: `
    <div class="container">
      <div class="row">
        <div class="header">
          <span class="icon">
            <ng-icon name="lucideBoneFracture" />
          </span>
          <h2>No Workflow Entry Point.</h2>
        </div>
        <p>
          <span
            >This project has a workflow files/folder, but it has no <code>main.py</code> entry
            point. <br />
            Praide needs <code>.praide/workflows/main.py</code> to start a run.
          </span>
        </p>
        @if (workflow.choiceIssue(); as choiceIssue) {
          <p role="alert">{{ choiceIssue }}</p>
          <button class="btn-action" (click)="automatic()">Automatic</button>
        } @else {
          <div class="solution">Use another workflow or edit local workflow:</div>
        }
        <div class="options">
          @for (option of workflow.status()?.sources; track $index) {
            @if (workflow.choiceIssue() ? workflow.choiceOptions()[option.source] : option.status === 'ok') {
              <button class="option" [class.active]="choice() === option.source"
                (click)="workflow.choiceIssue() ? chooseSource(option.source) : choseOption(option.source)">
                <span>{{ option.source | titlecase }}</span>
                <span class="action">Use</span>
              </button>
            }
          }
          @if (!workflow.choiceIssue() || projectNeedsEntry()) {
            <button class="option" [class.active]="choice() === 'project'" (click)="choseOption('project')">
              <span>Local</span>
              <span class="action">Setup (Create & Edit Local workflow)</span>
            </button>
          }
        </div>
      </div>
      <div class="btn-group">
        <button class="btn-primary" (click)="cancel()">Cancel</button>
        <button class="btn-action" [disabled]="!choice()" (click)="confirm()">Confirm</button>
      </div>
    </div>
  `,
  styles: `
    .container {
      padding: var(--space-8) var(--space-10);
      color: var(--color-text-secondary);
    }
    .header {
      display: flex;
      flex-direction: row;
      align-items: center;
      gap: var(--space-12);
      color: var(--color-text-primary);
      span.icon {
        padding: var(--space-4);
        border-radius: var(--radius-chip);
        background: var(--color-error-bg);
        color: var(--color-error-fg);
        ng-icon {
          font-size: var(--font-size-section-title);
        }
      }
    }
    p {
      file-icon {
        margin: var(--space-4);
      }
    }
    code {
      background-color: var(--color-surface-raised-hover);
      padding: 0 var(--space-2);
      border-radius: var(--radius-chip);
      color: var(--color-text-primary);
      font-weight: bold;
    }
    .options {
      background: var(--color-surface-base);
      margin: var(--space-10) 0;
      border-radius: var(--radius-chip);
      border: 1px solid var(--color-border);
      padding: var(--space-4);
    }
    .option {
      width: 100%;
      border: 0;
      background: transparent;
      color: inherit;
      text-align: left;
      display: flex;
      align-items: center;
      justify-content: space-between;
      padding: var(--space-6);
      border-radius: var(--radius-chip);
      cursor: pointer;
      &.active {
        background: var(--color-surface-hover);
      }
      &:hover {
        background-color: var(--color-surface-hover);
      }
    }
    .btn-group {
      display: flex;
      justify-content: end;
      gap: var(--space-10);
      margin-top: var(--space-16);
    }
    .action {
      color: var(--color-text-muted);
    }
  `,
  imports: [NgIcon, TitleCasePipe],
  providers: [provideIcons({ lucideBoneFracture })],
})
export class NoEntry {
  readonly workflow = inject(WorkflowService);
  private readonly ref = inject<DialogRef<NoEntryResult | undefined>>(DialogRef);

  choice = signal<string | null>(null);
  private creating = signal(false);
  constructor() {
    effect(() => {
      if (!this.workflow.needsChoice() && !this.creating()) {
        this.ref.close();
      }
    });
  }
  cancel() {
    this.ref.close();
  }
  choseOption(option: string) {
    this.choice.set(option);
  }

  projectNeedsEntry(): boolean {
    return this.workflow.status()?.sources.some(
      (source) => source.source === 'project' && source.status === 'no-entry',
    ) ?? false;
  }

  async chooseSource(scope: 'project' | 'global' | 'bundled') {
    await this.workflow.choose(scope);
    this.ref.close();
  }

  async automatic() {
    await this.workflow.clearChoice();
    this.ref.close();
  }

  async confirm() {
    switch (this.choice()) {
      case 'project':
        this.creating.set(true);
        const created = await this.workflow.create('project', 'blank');
        if (created?.kind !== 'created') {
          this.creating.set(false);
          return;
        }
        const trust = this.workflow.trust();
        if (trust) {
          await this.workflow.approve(trust.folderHash);
        }
        this.ref.close({ kind: 'local', entryPath: created.entryPath });
        break;

      case 'global':
        await this.workflow.choose('global');
        this.ref.close();
        break;

      case 'bundled':
        await this.workflow.choose('bundled');
        this.ref.close();
        break;
    }
  }
}
