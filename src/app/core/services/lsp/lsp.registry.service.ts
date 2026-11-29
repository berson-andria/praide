import { Injectable, signal } from '@angular/core';
import { invoke } from '@tauri-apps/api/core';

export type LspAvailability =
  | { state: 'available'; command: string; source: 'path' }
  | { state: 'missing' }
  | { state: 'broken'; command: string; reason: string };

export interface LspServerInfo {
  id: string;
  name: string;
  /** Monaco language ids. */
  languages: string[];
  /** Lower is tried first. */
  priority: number;
  args: string[];
  installHint: string;
  homepage?: string | null;
  availability: LspAvailability;
  command: string;
}

/**
 * The language servers Rust knows about and what is runnable here. Rust owns the list
 * (`servers.json`) and the detection; this only mirrors it. Re-run `refresh()` after
 * anything that could change availability.
 */
@Injectable({ providedIn: 'root' })
export class LspRegistry {
  private readonly _servers = signal<LspServerInfo[]>([]);
  private pending?: Promise<void>;

  /** Best first (priority, then id). */
  readonly servers = this._servers.asReadonly();

  /** Concurrent calls share one request. */
  refresh(): Promise<void> {
    this.pending ??= invoke<LspServerInfo[]>('lsp_servers')
      .then((list) => this._servers.set(list))
      .finally(() => (this.pending = undefined));
    return this.pending;
  }

  /** Servers for a Monaco language id, best first. Reactive when read inside a computed or effect. */
  forLanguage(languageId: string): LspServerInfo[] {
    return this._servers().filter((s) => s.languages.includes(languageId));
  }

  byId(id: string): LspServerInfo | undefined {
    return this._servers().find((s) => s.id === id);
  }
}
