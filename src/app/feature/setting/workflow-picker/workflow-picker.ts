import {
  ChangeDetectionStrategy,
  Component,
  computed,
  ElementRef,
  inject,
  signal,
} from '@angular/core';
import { DialogRef } from '@angular/cdk/dialog';
import { NgIcon, provideIcons } from '@ng-icons/core';
import {
  lucideArrowUpToLine,
  lucideCheck,
  lucideFolder,
  lucideGlobe,
  lucidePackage,
} from '@ng-icons/lucide';
import { ask } from '@tauri-apps/plugin-dialog';
import type { WorkflowScope } from '../../../shared/models/agent.model';
import { WorkflowService } from '../../../core/services/runs/workflow.service';
import { NoticeManager } from '../../../core/services/notification/notification.service';

type PickerAction = 'choose' | 'global' | 'create';

/**
 * Quick-pick dialog. The frame (background, border, radius, shadow) comes from the dialog panel,
 * as with the branch picker; this component only fills it.
 */
@Component({
  selector: 'app-workflow-picker',
  standalone: true,
  imports: [NgIcon],
  providers: [
    provideIcons({ lucideArrowUpToLine, lucideCheck, lucideFolder, lucideGlobe, lucidePackage }),
  ],
  templateUrl: './workflow-picker.html',
  styleUrl: './workflow-picker.scss',
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class WorkflowPicker {
  protected readonly workflow = inject(WorkflowService);
  private readonly notices = inject(NoticeManager);
  private readonly ref = inject<DialogRef<void>>(DialogRef);
  private readonly host = inject<ElementRef<HTMLElement>>(ElementRef);

  readonly selectedTemplate = signal('');
  readonly message = signal<string | null>(null);
  /** Which operation is running. Drives the busy label of the right control only. */
  readonly action = signal<PickerAction | null>(null);
  readonly busy = computed(() => this.action() !== null);

  readonly icons: Record<WorkflowScope, string> = {
    project: 'lucideFolder',
    global: 'lucideGlobe',
    bundled: 'lucidePackage',
  };

  constructor() {
    void this.workflow.refresh();
  }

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
    return this.sources().filter(
      (item) =>
        this.sourceStatus(item.scope)?.status === 'ok' && this.workflow.choiceOptions()[item.scope],
    );
  }

  get hasNoLocalWorkflow(): boolean {
    return this.sourceStatus('project')?.status === 'empty';
  }

  /** The "Set local workflow as global" action only makes sense when a local workflow is listed. */
  showMakeGlobal(): boolean {
    return this.availableSources().some((item) => item.scope === 'project');
  }

  isActive(scope: WorkflowScope): boolean {
    return this.workflow.status()?.active === scope;
  }

  isUntrusted(scope: WorkflowScope): boolean {
    return scope === 'project' && this.workflow.trustState() !== 'trusted';
  }

  statusLabel(scope: WorkflowScope, status: string): string {
    if (this.isUntrusted(scope)) return 'Not trusted';
    return status === 'ok' ? 'Ready' : status.charAt(0).toUpperCase() + status.slice(1);
  }

  /** The source's own message wins; otherwise explain why a local workflow is not trusted. */
  rowMessage(scope: WorkflowScope, source: { message?: string | null }): string | null {
    if (source.message) return source.message;
    if (!this.isUntrusted(scope)) return null;
    return this.workflow.trustState() === 'unreviewed'
      ? 'The workflow has not been reviewed yet.'
      : 'The workflow changed since it was last reviewed.';
  }

  templateDescription(template: object): string | null {
    return (template as { description?: string }).description ?? null;
  }

  /**
   * PLACEHOLDER: trust the local workflow so it can run and be made global.
   * TODO: call the WorkflowService trust method, then `await this.workflow.refresh()`;
   * the "Not trusted" state and the disabled "Set local workflow as global" action clear on their own.
   */
  trustWorkflow(): void {
    // Intentionally empty until the service call exists.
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
        {
          title: 'Replace the global workflow',
          okLabel: 'Replace',
          cancelLabel: 'Cancel',
          kind: 'warning',
        },
      );
      if (!confirmed) return;
    }

    this.action.set('global');
    const result = await this.workflow.makeGlobal(replace);
    if (result) {
      this.notices.info("This project's workflow is now the global workflow.");
      this.ref.close();
    }
    this.action.set(null);
  }

  async choose(scope: WorkflowScope): Promise<void> {
    if (!this.workflow.choiceOptions()[scope] || this.busy()) return;
    this.action.set('choose');
    if (await this.workflow.choose(scope)) this.ref.close();
    this.action.set(null);
  }

  async createLocal(): Promise<void> {
    const template = this.selectedTemplate();
    if (!template || this.busy()) return;
    this.action.set('create');
    this.message.set(null);
    const result = await this.workflow.create('project', template);
    if (result?.kind === 'created') this.ref.close();
    else if (result?.kind === 'exists')
      this.message.set('A local workflow already exists. Refreshing workflow status.');
    else
      this.message.set(
        'The local workflow could not be created. See the notification for details.',
      );
    this.action.set(null);
  }

  selectTemplate(id: string): void {
    if (!this.busy()) this.selectedTemplate.set(id);
  }

  /** Up/Down move between the action, the sources and the templates. Enter uses the native click. */
  onKeydown(event: KeyboardEvent): void {
    if (event.key !== 'ArrowDown' && event.key !== 'ArrowUp') return;
    const items = Array.from(
      this.host.nativeElement.querySelectorAll<HTMLElement>('[data-nav]:not(:disabled)'),
    );
    if (!items.length) return;
    const current = items.indexOf(document.activeElement as HTMLElement);
    const step = event.key === 'ArrowDown' ? 1 : -1;
    items[(current + step + items.length) % items.length].focus();
    event.preventDefault();
  }

  close(): void {
    this.ref.close();
  }
}
