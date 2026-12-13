import { ChangeDetectionStrategy, Component, inject, signal } from '@angular/core';
import { DialogRef } from '@angular/cdk/dialog';
import { ask } from '@tauri-apps/plugin-dialog';
import type { WorkflowScope } from '../../../shared/models/agent.model';
import { WorkflowService } from '../../../core/services/runs/workflow.service';
import { NoticeManager } from '../../../core/services/notification/notification.service';

@Component({
  selector: 'app-workflow-picker',
  standalone: true,
  templateUrl: './workflow-picker.html',
  styleUrl: './workflow-picker.scss',
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class WorkflowPicker {
  protected readonly workflow = inject(WorkflowService);
  private readonly notices = inject(NoticeManager);
  private readonly ref = inject<DialogRef<void>>(DialogRef);
  readonly selectedTemplate = signal('');
  readonly busy = signal(false);
  readonly message = signal<string | null>(null);

  constructor() { void this.workflow.refresh(); }

  sources(): { scope: WorkflowScope; label: string }[] {
    return [
      { scope: 'project', label: 'Local' },
      { scope: 'global', label: 'Global' },
      { scope: 'bundled', label: 'Bundled' },
    ];
  }

  sourceStatus(scope: WorkflowScope) {
    return this.workflow.status()?.sources.find((source) => source.source === scope);
  }

  availableSources(): { scope: WorkflowScope; label: string }[] {
    return this.sources().filter((item) =>
      this.sourceStatus(item.scope)?.status === 'ok' && this.workflow.choiceOptions()[item.scope],
    );
  }

  get hasNoLocalWorkflow(): boolean {
    return this.sourceStatus('project')?.status === 'empty';
  }

  makeGlobalDisabledReason(): string {
    if (this.workflow.trustState() !== 'trusted') return 'The local workflow is not trusted.';
    return '';
  }

  async makeGlobal(): Promise<void> {
    if (!this.workflow.canMakeGlobal() || this.busy()) return;
    const replace = this.workflow.globalExists();
    if (replace) {
      const confirmed = await ask(
        "A global workflow already exists. It will be kept as workflows.previous and replaced by this project's workflow.",
        { title: 'Replace the global workflow', okLabel: 'Replace', cancelLabel: 'Cancel', kind: 'warning' },
      );
      if (!confirmed) return;
    }

    this.busy.set(true);
    const result = await this.workflow.makeGlobal(replace);
    if (result) {
      this.notices.info("This project's workflow is now the global workflow.");
      this.ref.close();
    }
    this.busy.set(false);
  }

  async choose(scope: WorkflowScope): Promise<void> {
    if (!this.workflow.choiceOptions()[scope] || this.busy()) return;
    this.busy.set(true);
    if (await this.workflow.choose(scope)) this.ref.close();
    this.busy.set(false);
  }

  async createLocal(): Promise<void> {
    const template = this.selectedTemplate();
    if (!template || this.busy()) return;
    this.busy.set(true);
    this.message.set(null);
    const result = await this.workflow.create('project', template);
    if (result?.kind === 'created') this.ref.close();
    else if (result?.kind === 'exists') this.message.set('A local workflow already exists. Refreshing workflow status.');
    else this.message.set('The local workflow could not be created. See the notification for details.');
    this.busy.set(false);
  }

  selectTemplate(event: Event): void {
    this.selectedTemplate.set((event.target as HTMLSelectElement).value);
  }

  close(): void { this.ref.close(); }
}
