import { Injectable, inject, signal } from '@angular/core';
import { Channel, invoke } from '@tauri-apps/api/core';
import type { OutputLevel } from '../../../feature/output/output.model';
import { OutputService } from '../../../feature/output/output.service';
import { LspRegistry } from './lsp.registry.service';

export type InstallPhase =
  | 'preparing'
  | 'downloading'
  | 'verifying'
  | 'extracting'
  | 'installing'
  | 'done';

export interface InstallProgress {
  phase: InstallPhase;
  /** Bytes so far (downloads only). */
  done: number;
  /** Bytes in all, when the server said; null while unknown or for package managers. */
  total: number | null;
  message: string;
}

/** An install that is not running leaves no entry, except a failed one, which keeps its error. */
export type InstallState =
  | { status: 'running'; progress: InstallProgress }
  | { status: 'failed'; error: string };

/** What Rust returns as the error of a cancelled install. */
const CANCELLED = 'cancelled';

/**
 * Installs language servers into Praide's own folder and tracks it. It is not tied to any dialog or
 * page: an install keeps running if the screen that started it closes, and every screen can show it.
 * Progress is also written to the Language Servers channel of the Output panel.
 */
@Injectable({ providedIn: 'root' })
export class LspInstall {
  private readonly registry = inject(LspRegistry);
  private readonly output = inject(OutputService);
  private readonly _state = signal<Record<string, InstallState>>({});

  /** By server id. */
  readonly state = this._state.asReadonly();

  stateOf(id: string): InstallState | undefined {
    return this._state()[id];
  }

  isRunning(id: string): boolean {
    return this._state()[id]?.status === 'running';
  }

  /** Resolves to true when the server was installed and is ready to use; never rejects. */
  async install(id: string): Promise<boolean> {
    if (this.isRunning(id)) return false;
    const name = this.registry.byId(id)?.name ?? id;

    const channel = new Channel<InstallProgress>();
    let finished = false; // a late progress message must not revive a finished install
    let lastPhase: InstallPhase | null = null;
    let lastQuarter = -1;
    channel.onmessage = (progress) => {
      if (finished) return;
      this.set(id, { status: 'running', progress });
      if (progress.phase !== lastPhase) {
        lastPhase = progress.phase;
        if (progress.phase !== 'done') this.log('info', `${name}: ${progress.message}`);
      } else if (progress.phase === 'downloading' && progress.total) {
        const quarter = Math.floor((progress.done / progress.total) * 4);
        if (quarter > lastQuarter && quarter < 4) {
          lastQuarter = quarter;
          this.log('info', `${name}: downloaded ${megabytes(progress.done)} of ${megabytes(progress.total)}`);
        }
      }
    };

    this.set(id, {
      status: 'running',
      progress: { phase: 'preparing', done: 0, total: null, message: 'Starting…' },
    });
    try {
      await invoke('lsp_install', { serverId: id, onProgress: channel });
      finished = true;
      this.clear(id);
      await this.registry.check([id], true).catch(() => undefined);
      this.log('info', `${name}: installed`);
      return true;
    } catch (error) {
      finished = true;
      const message = typeof error === 'string' ? error : 'Could not install the language server.';
      if (message === CANCELLED) {
        this.clear(id);
        this.log('info', `${name}: install cancelled`);
      } else {
        this.set(id, { status: 'failed', error: message });
        this.log('error', `${name}: install failed. ${message}`);
      }
      return false;
    }
  }

  /** Asks a running install to stop. It stops at its next step and cleans up after itself. */
  async cancel(id: string): Promise<void> {
    await invoke('lsp_install_cancel', { serverId: id }).catch(() => undefined);
  }

  /** Removes what Praide installed for a server. Resolves to an error message, or null on success. */
  async uninstall(id: string): Promise<string | null> {
    const name = this.registry.byId(id)?.name ?? id;
    try {
      await invoke('lsp_uninstall', { serverId: id });
      await this.registry.check([id], true).catch(() => undefined);
      this.log('info', `${name}: uninstalled`);
      return null;
    } catch (error) {
      const message = typeof error === 'string' ? error : 'Could not remove the language server.';
      this.log('error', `${name}: ${message}`);
      return message;
    }
  }

  /** Forgets a failed install (for example when the user dismisses the error). */
  dismiss(id: string): void {
    if (this._state()[id]?.status === 'failed') this.clear(id);
  }

  private set(id: string, state: InstallState): void {
    this._state.update((current) => ({ ...current, [id]: state }));
  }

  private clear(id: string): void {
    this._state.update((current) => {
      const { [id]: _removed, ...rest } = current;
      return rest;
    });
  }

  private log(level: OutputLevel, message: string): void {
    this.output.append('lsp', level, message);
  }
}

function megabytes(bytes: number): string {
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}
