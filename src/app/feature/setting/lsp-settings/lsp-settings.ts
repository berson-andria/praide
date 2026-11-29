import { ChangeDetectionStrategy, Component, computed, inject, signal } from '@angular/core';
import { LspInstall } from '../../../core/services/lsp/lsp-install.service';
import { LspPreferences, pickServer } from '../../../core/services/lsp/lsp-selection';
import {
  availabilityLabel,
  installNeeds,
  languageLabel,
} from '../../../core/services/lsp/lsp-text';
import {
  LspAvailability,
  LspRegistry,
  LspServerInfo,
} from '../../../core/services/lsp/lsp.registry.service';
import { SettingsService } from '../settings.service';

interface LanguageCard {
  id: string;
  label: string;
  servers: LspServerInfo[];
  /** The server that will run for this language, only when it is installed. */
  active?: string;
}

/** Languages & LSP: per language, which server runs; install, remove, turn off. */
@Component({
  selector: 'app-lsp-settings',
  standalone: true,
  changeDetection: ChangeDetectionStrategy.OnPush,
  styles: [
    `
      .bar { display: flex; align-items: center; gap: var(--space-8); margin-bottom: var(--space-10); }
      .note { flex: 1; color: var(--color-text-faint); font-size: var(--font-size-small); }
      .link { background: none; border: 0; padding: 0; color: var(--color-action); cursor: pointer; font: inherit; }
      .link:disabled { opacity: 0.5; cursor: default; }
      .card { margin: 0 0 var(--space-10); padding: 0; border: 0; }
      .card__title { padding: 0; margin-bottom: var(--space-4); font-weight: var(--font-weight-medium); }
      .choice, .server { display: flex; align-items: flex-start; gap: var(--space-8); padding: var(--space-6) var(--space-8); border-radius: var(--space-4); }
      .choice:hover, .server:hover { background: var(--color-surface-raised); }
      .server__text { flex: 1; display: flex; flex-wrap: wrap; align-items: center; gap: var(--space-2) var(--space-8); }
      .server__name { font-weight: var(--font-weight-medium); }
      .badge { padding: 0 var(--space-6); border-radius: var(--space-4); background: var(--color-surface-raised); color: var(--color-action); font-size: var(--font-size-small); }
      .status { color: var(--color-text-faint); font-size: var(--font-size-small); }
      .status[data-state='broken'], .error { color: var(--color-error-fg); font-size: var(--font-size-small); }
      .hint { flex-basis: 100%; color: var(--color-text-faint); font-size: var(--font-size-small); }
      .actions { flex-basis: 100%; display: flex; flex-wrap: wrap; align-items: center; gap: var(--space-8); }
      progress { width: 160px; height: 6px; accent-color: var(--color-action); }
      .enabled { display: flex; align-items: center; gap: var(--space-4); color: var(--color-text-faint); font-size: var(--font-size-small); }
      .offer { margin-top: var(--space-4); padding: 0 var(--space-8); }
      input[type='radio'], input[type='checkbox'] { accent-color: var(--color-action); }
    `,
  ],
  template: `
    <div class="bar">
      <span class="note">
        Servers are found on the PATH Praide started with, or installed by Praide into its own folder.
      </span>
      <button type="button" class="link" [disabled]="checking()" (click)="recheck()">
        {{ checking() ? 'Checking…' : 'Check again' }}
      </button>
    </div>

    @for (card of cards(); track card.id) {
      <fieldset class="card">
        <legend class="card__title">{{ card.label }}</legend>

        @if (card.servers.length > 1) {
          <label class="choice">
            <input
              type="radio"
              [name]="'lsp-' + card.id"
              [checked]="choice(card) === 'auto'"
              (change)="choose(card, 'auto')"
            />
            <span class="server__text">
              <span class="server__name">Automatic</span>
              <span class="status">use the first installed server</span>
            </span>
          </label>
        }

        @for (s of card.servers; track s.id) {
          <div class="server">
            @if (card.servers.length > 1) {
              <input
                type="radio"
                [name]="'lsp-' + card.id"
                [checked]="choice(card) === s.id"
                [attr.aria-label]="'Use ' + s.name + ' for ' + card.label"
                (change)="choose(card, s.id)"
              />
            }
            <div class="server__text">
              <span class="server__name">{{ s.name }}</span>
              @if (card.active === s.id) {
                <span class="badge">In use</span>
              }
              <span class="status" [attr.data-state]="availability(s.id)?.state ?? 'checking'">
                {{ statusLabel(s) }}
              </span>

              <div class="actions">
                @if (installer.stateOf(s.id); as install) {
                  @if (install.status === 'running') {
                    <progress
                      [attr.max]="install.progress.total"
                      [attr.value]="install.progress.total ? install.progress.done : null"
                      [attr.aria-label]="'Installing ' + s.name"
                    ></progress>
                    <span class="status">{{ install.progress.message }}</span>
                    <button type="button" class="link" (click)="installer.cancel(s.id)">Cancel</button>
                  } @else {
                    <span class="error" role="alert">{{ install.error }}</span>
                    <button type="button" class="link" (click)="installer.install(s.id)">Try again</button>
                    <button type="button" class="link" (click)="installer.dismiss(s.id)">Dismiss</button>
                  }
                } @else if (canInstall(s)) {
                  <button type="button" class="link" (click)="installer.install(s.id)">
                    Install {{ s.install?.version }}
                  </button>
                  <span class="status">{{ needs(s) }}</span>
                } @else if (isManaged(s.id)) {
                  <button type="button" class="link" (click)="uninstall(s.id)">Uninstall</button>
                }
                @if (removeError()[s.id]; as message) {
                  <span class="error" role="alert">{{ message }}</span>
                }
              </div>

              @if (availability(s.id)?.state !== 'available' && !s.install) {
                <code class="hint">{{ s.installHint }}</code>
              }
            </div>
            <label class="enabled">
              <input
                type="checkbox"
                [checked]="!isDisabled(s.id)"
                (change)="setEnabled(s.id, $any($event.target).checked)"
              />
              Enabled
            </label>
          </div>
        }
        <label class="enabled offer">
          <input
            type="checkbox"
            [checked]="!isQuiet(card.id)"
            (change)="setOffer(card.id, $any($event.target).checked)"
          />
          Offer to install a server when I open a {{ card.label }} file and none is installed
        </label>
      </fieldset>
    } @empty {
      <p class="note">No language servers are registered.</p>
    }
  `,
})
export class LspSettings {
  private readonly registry = inject(LspRegistry);
  protected readonly installer = inject(LspInstall);
  private readonly settings = inject(SettingsService);
  private readonly disabled = this.settings.get<string[]>('lsp.disabledServers');
  private readonly preferred = this.settings.get<string[]>('lsp.preferredServers');
  private readonly dontAsk = this.settings.get<string[]>('lsp.dontAskLanguages');

  protected readonly checking = signal(false);
  protected readonly removeError = signal<Record<string, string>>({});

  protected readonly cards = computed<LanguageCard[]>(() => {
    const servers = this.registry.servers();
    const availability = this.registry.availability();
    const prefs: LspPreferences = { disabled: this.disabled(), preferred: this.preferred() };
    return [...new Set(servers.flatMap((s) => s.languages))].sort().map((id) => {
      const picked = pickServer(id, servers, availability, prefs);
      return {
        id,
        label: languageLabel(id),
        servers: servers.filter((s) => s.languages.includes(id)),
        active: picked && availability[picked.id]?.state === 'available' ? picked.id : undefined,
      };
    });
  });

  constructor() {
    // Looks at every registered server once, when this page opens. Nothing is looked up before that.
    void this.registry
      .load()
      .then(() => this.registry.checkAll())
      .catch((e) => console.error('Could not load language servers:', e));
  }

  protected availability(id: string): LspAvailability | undefined {
    return this.registry.availability()[id];
  }

  protected isDisabled(id: string): boolean {
    return this.disabled().includes(id);
  }

  /** The server the user chose for this language, or 'auto'. */
  protected choice(card: LanguageCard): string {
    return this.preferred().find((id) => card.servers.some((s) => s.id === id)) ?? 'auto';
  }

  protected choose(card: LanguageCard, id: string): void {
    const forThisLanguage = new Set(card.servers.map((s) => s.id));
    const rest = this.preferred().filter((p) => !forThisLanguage.has(p));
    this.save('lsp.preferredServers', id === 'auto' ? rest : [id, ...rest]);
  }

  protected setEnabled(id: string, enabled: boolean): void {
    const rest = this.disabled().filter((d) => d !== id);
    this.save('lsp.disabledServers', enabled ? rest : [...rest, id]);
  }

  protected statusLabel(s: LspServerInfo): string {
    return availabilityLabel(this.availability(s.id));
  }

  /** True when Praide will not ask about this language. */
  protected isQuiet(language: string): boolean {
    return this.dontAsk().includes(language);
  }

  protected setOffer(language: string, offer: boolean): void {
    const rest = this.dontAsk().filter((l) => l !== language);
    this.save('lsp.dontAskLanguages', offer ? rest : [...rest, language]);
  }

  /** Praide can install it, and it is not installed. */
  protected canInstall(s: LspServerInfo): boolean {
    const a = this.availability(s.id);
    return !!s.install && !!a && a.state !== 'available';
  }

  protected isManaged(id: string): boolean {
    const a = this.availability(id);
    return a?.state === 'available' && a.source === 'managed';
  }

  /** What the install needs on the machine, in words. */
  protected needs(s: LspServerInfo): string {
    return installNeeds(s);
  }

  protected async uninstall(id: string): Promise<void> {
    this.removeError.update(({ [id]: _cleared, ...rest }) => rest);
    const error = await this.installer.uninstall(id);
    if (error) this.removeError.update((current) => ({ ...current, [id]: error }));
  }

  protected async recheck(): Promise<void> {
    this.checking.set(true);
    try {
      await this.registry.checkAll(true);
    } finally {
      this.checking.set(false);
    }
  }

  /** Always writes at user scope. The UI reads the effective value, so a workspace override still shows truthfully. */
  private save(
    key: 'lsp.disabledServers' | 'lsp.preferredServers' | 'lsp.dontAskLanguages',
    value: string[],
  ): void {
    this.settings.set(key, value, 'user');
  }
}
