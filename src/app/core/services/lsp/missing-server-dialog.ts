import {
  ChangeDetectionStrategy,
  Component,
  computed,
  effect,
  inject,
  signal,
  untracked,
} from '@angular/core';
import { DIALOG_DATA, DialogRef } from '@angular/cdk/dialog';
import { DIALOG_STYLES } from '../../../feature/git/features/dialogs/dialog-shared';
import { SettingsService } from '../../../feature/setting/settings.service';
import { LspInstall } from './lsp-install.service';
import { availabilityLabel, installNeeds, languageLabel } from './lsp-text';
import { LspRegistry, LspServerInfo } from './lsp.registry.service';

export interface MissingServerDialogData {
  languageId: string;
  /** The candidates, preferred first. */
  serverIds: string[];
}

/**
 * No language server can run for a language. Pick one and install it. The install runs in the
 * background: closing this dialog does not stop it, and it finishes by itself.
 */
@Component({
  selector: 'app-missing-server-dialog',
  changeDetection: ChangeDetectionStrategy.OnPush,
  styles: [
    DIALOG_STYLES,
    `
      .intro { margin-bottom: var(--space-10); }
      .choices { display: flex; flex-direction: column; gap: var(--space-2); }
      .choice { display: flex; align-items: flex-start; gap: var(--space-8); padding: var(--space-6) var(--space-8); border-radius: var(--space-4); }
      .choice:hover { background: var(--color-surface-raised); }
      .choice input { accent-color: var(--color-action); }
      .choice__text { flex: 1; display: flex; flex-wrap: wrap; align-items: center; gap: var(--space-2) var(--space-8); }
      .choice__name { font-weight: var(--font-weight-medium); }
      .status { color: var(--color-text-faint); font-size: var(--font-size-small); }
      .status[data-state='broken'] { color: var(--color-error-fg); }
      .manual { margin-top: var(--space-8); }
      .manual code { display: block; margin-top: var(--space-4); }
      .progress { display: flex; align-items: center; gap: var(--space-8); margin-top: var(--space-10); }
      .progress progress { flex: 1; height: 6px; accent-color: var(--color-action); }
      .link { background: none; border: 0; padding: 0; color: var(--color-action); cursor: pointer; font: inherit; }
      .link:disabled { opacity: 0.5; cursor: default; }
      .error { margin-top: var(--space-8); color: var(--color-error-fg); }
      .dont { display: flex; align-items: center; gap: var(--space-4); margin-right: auto; }
      .dont input { accent-color: var(--color-action); }
    `,
  ],
  template: `
    <p class="intro">
      A language server adds completion, error checking and go-to-definition for {{ label }} files.
      Install one to turn them on.
    </p>

    <div class="choices" role="radiogroup" [attr.aria-label]="'Language server for ' + label">
      @for (s of servers(); track s.id) {
        <label class="choice">
          @if (servers().length > 1) {
            <input
              type="radio"
              name="server"
              [checked]="selected() === s.id"
              [disabled]="installing()"
              (change)="selected.set(s.id)"
            />
          }
          <span class="choice__text">
            <span class="choice__name">{{ s.name }}</span>
            <span class="status" [attr.data-state]="availability(s)?.state ?? 'checking'">
              {{ statusLabel(s) }}
            </span>
            @if (s.install) {
              <span class="status">{{ needs(s) || 'installed by Praide, nothing else needed' }}</span>
            } @else {
              <span class="status">Praide cannot install this one</span>
            }
          </span>
        </label>
      }
    </div>

    @if (current(); as server) {
      @if (!server.install) {
        <div class="manual">
          <span class="status">Install it by hand, then check again:</span>
          <code>{{ server.installHint }}</code>
          <button type="button" class="link" [disabled]="checking()" (click)="recheck()">
            {{ checking() ? 'Checking…' : 'Check again' }}
          </button>
        </div>
      }
    }

    @if (progress(); as p) {
      <div class="progress" aria-live="polite">
        <progress
          [attr.max]="p.total"
          [attr.value]="p.total ? p.done : null"
          [attr.aria-label]="'Installing ' + (current()?.name ?? 'the language server')"
        ></progress>
        <span class="status">{{ p.message }}</span>
        <button type="button" class="link" (click)="cancel()">Cancel</button>
      </div>
    }

    @if (error(); as message) {
      <p class="error" role="alert">{{ message }}</p>
    }

    <div class="actions">
      <label class="dont">
        <input
          type="checkbox"
          [checked]="dontAsk()"
          (change)="dontAsk.set($any($event.target).checked)"
        />
        <span class="hint">Don’t ask again for {{ label }}</span>
      </label>
      <button type="button" class="btn-primary" (click)="close()">
        {{ installing() ? 'Continue in background' : 'Not now' }}
      </button>
      <button type="button" class="btn-action" [disabled]="!canInstall()" (click)="install()">
        {{ error() ? 'Try again' : 'Install' }}
      </button>
    </div>
  `,
})
export class MissingServerDialog {
  private readonly ref = inject<DialogRef<'installed' | undefined>>(DialogRef);
  private readonly rawData = inject(DIALOG_DATA, { optional: true }) as
    | { childData?: MissingServerDialogData }
    | MissingServerDialogData
    | null;
  protected readonly data: MissingServerDialogData =
    this.rawData && 'childData' in this.rawData
      ? (this.rawData.childData ?? { languageId: '', serverIds: [] })
      : ((this.rawData as MissingServerDialogData | null) ?? { languageId: '', serverIds: [] });

  private readonly registry = inject(LspRegistry);
  private readonly installer = inject(LspInstall);
  private readonly settings = inject(SettingsService);

  protected readonly label = languageLabel(this.data.languageId);
  protected readonly dontAsk = signal(false);
  protected readonly checking = signal(false);

  protected readonly servers = computed(() =>
    this.data.serverIds
      .map((id) => this.registry.byId(id))
      .filter((s): s is LspServerInfo => s !== undefined),
  );

  /** The first one Praide can install, else the first. */
  protected readonly selected = signal(this.initialChoice());

  protected readonly current = computed(() => this.servers().find((s) => s.id === this.selected()));
  protected readonly installing = computed(() => this.installer.isRunning(this.selected()));
  protected readonly canInstall = computed(() => !!this.current()?.install && !this.installing());

  protected readonly progress = computed(() => {
    const state = this.installer.stateOf(this.selected());
    return state?.status === 'running' ? state.progress : null;
  });

  protected readonly error = computed(() => {
    const state = this.installer.stateOf(this.selected());
    return state?.status === 'failed' ? state.error : null;
  });

  private closed = false;

  constructor() {
    // Close by itself once a server for this language can run: installed here, or by hand and re-checked.
    effect(() => {
      const ready = this.data.serverIds.some(
        (id) => this.registry.availability()[id]?.state === 'available',
      );
      if (ready) untracked(() => this.finish('installed'));
    });
  }

  protected availability(s: LspServerInfo) {
    return this.registry.availability()[s.id];
  }

  protected statusLabel(s: LspServerInfo): string {
    return availabilityLabel(this.availability(s));
  }

  protected needs(s: LspServerInfo): string {
    return installNeeds(s);
  }

  /** Starts the install and returns at once: the dialog shows it, and so do Settings and the Output panel. */
  protected install(): void {
    void this.installer.install(this.selected());
  }

  protected cancel(): void {
    void this.installer.cancel(this.selected());
  }

  protected async recheck(): Promise<void> {
    this.checking.set(true);
    try {
      await this.registry.check(this.data.serverIds, true);
    } finally {
      this.checking.set(false);
    }
  }

  /** "Not now" and "Continue in background". An install in progress keeps running. */
  protected close(): void {
    this.finish(undefined);
  }

  private finish(result: 'installed' | undefined): void {
    if (this.closed) return;
    this.closed = true;
    if (this.dontAsk()) {
      const current = this.settings.get<string[]>('lsp.dontAskLanguages')();
      const language = this.data.languageId;
      this.settings.set('lsp.dontAskLanguages', [...current.filter((l) => l !== language), language], 'user');
    }
    this.ref.close(result);
  }

  private initialChoice(): string {
    const servers = this.data.serverIds.map((id) => this.registry.byId(id));
    return (servers.find((s) => s?.install) ?? servers[0])?.id ?? '';
  }
}
