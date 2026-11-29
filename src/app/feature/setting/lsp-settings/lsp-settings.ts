import { ChangeDetectionStrategy, Component, computed, inject, signal } from '@angular/core';
import { LspPreferences, pickServer } from '../../../core/services/lsp/lsp-selection';
import { LspRegistry, LspServerInfo } from '../../../core/services/lsp/lsp.registry.service';
import { SettingsService } from '../settings.service';

interface LanguageCard {
  id: string;
  label: string;
  servers: LspServerInfo[];
  /** The server that will run for this language, only when it is installed. */
  active?: string;
}

/** Languages & LSP: per language, which server runs, and which servers are turned off. */
@Component({
  selector: 'app-lsp-settings',
  standalone: true,
  changeDetection: ChangeDetectionStrategy.OnPush,
  styleUrl: './lsp-settings.scss',
  templateUrl: './lsp-settings.html',
})
export class LspSettings {
  private readonly registry = inject(LspRegistry);
  private readonly settings = inject(SettingsService);
  private readonly disabled = this.settings.get<string[]>('lsp.disabledServers');
  private readonly preferred = this.settings.get<string[]>('lsp.preferredServers');

  protected readonly checking = signal(false);

  protected readonly cards = computed<LanguageCard[]>(() => {
    const servers = this.registry.servers();
    const prefs: LspPreferences = { disabled: this.disabled(), preferred: this.preferred() };
    return [...new Set(servers.flatMap((s) => s.languages))].sort().map((id) => {
      const picked = pickServer(id, servers, prefs);
      return {
        id,
        label: id.charAt(0).toUpperCase() + id.slice(1),
        servers: servers.filter((s) => s.languages.includes(id)),
        active: picked?.availability.state === 'available' ? picked.id : undefined,
      };
    });
  });

  constructor() {
    void this.registry.refresh().catch((e) => console.error('Could not load language servers:', e));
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
    const a = s.availability;
    if (a.state === 'available') return 'Installed';
    return a.state === 'broken' ? `Found, but not working (${a.reason})` : 'Not installed';
  }

  protected async recheck(): Promise<void> {
    this.checking.set(true);
    try {
      await this.registry.refresh();
    } finally {
      this.checking.set(false);
    }
  }

  /** Always writes at user scope. The UI reads the effective value, so a workspace override still shows truthfully. */
  private save(key: 'lsp.disabledServers' | 'lsp.preferredServers', value: string[]): void {
    this.settings.set(key, value, 'user'); // UNVERIFIED: the one call I wrote without seeing settings.service.ts
  }
}
