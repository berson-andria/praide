import { Injectable, inject } from '@angular/core';
import { firstValueFrom } from 'rxjs';
import { OutputService } from '../../../feature/output/output.service';
import { SettingsService } from '../../../feature/setting/settings.service';
import { DialogService } from '../dialog/dialog.service';
import { candidatesToOffer } from './lsp-selection';
import { languageLabel } from './lsp-text';
import { LspRegistry } from './lsp.registry.service';
import type { MissingServerDialogData } from './missing-server-dialog';

/**
 * Asks the user, once per language per session, to install a language server when a file is opened
 * and none can run. It never starts anything itself: the dialog installs through `LspInstall`, and
 * `LspManager` starts the server when the install finishes.
 */
@Injectable({ providedIn: 'root' })
export class LspPrompt {
  private readonly dialog = inject(DialogService);
  private readonly registry = inject(LspRegistry);
  private readonly settings = inject(SettingsService);
  private readonly output = inject(OutputService);
  private readonly disabled = this.settings.get<string[]>('lsp.disabledServers');
  private readonly preferred = this.settings.get<string[]>('lsp.preferredServers');
  private readonly dontAsk = this.settings.get<string[]>('lsp.dontAskLanguages');

  /** Languages already handled this session: asked, declined, or deliberately left alone. */
  private readonly handled = new Set<string>();
  /** One dialog at a time: opening a project with several languages asks one after the other. */
  private queue: Promise<void> = Promise.resolve();

  /** Fire and forget. Does nothing when a server can already run, or when this language was handled. */
  offer(languageId: string): void {
    if (this.handled.has(languageId)) return;
    const candidates = this.candidates(languageId);
    if (!candidates) return;

    this.handled.add(languageId);
    this.output.append(
      'lsp',
      'warn',
      `No language server is installed for ${languageLabel(languageId)}.`,
    );
    if (this.dontAsk().includes(languageId)) return;

    this.queue = this.queue
      .then(() => this.show(languageId))
      .catch((e) => console.error('Could not offer a language server:', e));
  }

  /** Do not ask about these languages again this session (the user just removed their server on purpose). */
  suppress(languages: readonly string[]): void {
    languages.forEach((language) => this.handled.add(language));
  }

  private candidates(languageId: string) {
    return candidatesToOffer(languageId, this.registry.servers(), this.registry.availability(), {
      disabled: this.disabled(),
      preferred: this.preferred(),
    });
  }

  private async show(languageId: string): Promise<void> {
    // It may have been sorted out while this waited its turn (an install, a server found by hand).
    const candidates = this.candidates(languageId);
    if (!candidates) return;

    const data: MissingServerDialogData = { languageId, serverIds: candidates.map((s) => s.id) };
    const { MissingServerDialog } = await import('./missing-server-dialog');
    const ref = this.dialog.open<'installed' | 'installing' | undefined>(MissingServerDialog, {
      title: `No language server for ${languageLabel(languageId)}`,
      data,
      width: 'min(520px, 92vw)',
    });
    await firstValueFrom(ref.closed, { defaultValue: undefined });
  }
}
