import { Injectable, signal } from '@angular/core';
import { invoke } from '@tauri-apps/api/core';

export type LspAvailability =
  | { state: 'available'; command: string; source: 'path' | 'managed' }
  | { state: 'missing' }
  | { state: 'broken'; command: string; reason: string };

export interface LspInstallInfo {
  method: 'download' | 'npm' | 'uv';
  /** A tool that must already be on the machine for the install to run. */
  requires: 'npm' | 'uv' | null;
  version: string;
  /** The oldest Node.js that can run the npm packages. */
  minNode?: string | null;
}

export interface LspServerInfo {
  id: string;
  name: string;
  /** Monaco language ids. */
  languages: string[];
  /** Lower is tried first. */
  priority: number;
  /** The bare program name. */
  command: string;
  args: string[];
  installHint: string;
  homepage?: string | null;
  /** Absent: Praide cannot install it here; `installHint` is for the user. */
  install?: LspInstallInfo | null;
}

/**
 * The language servers Rust knows about (a static list, loaded once) and, per server, whether it can
 * run on this machine. Availability is looked up on demand, for the servers asked about: a registry of
 * forty servers costs nothing until a file of that language is opened. Rust owns both; this mirrors them.
 */
@Injectable({ providedIn: 'root' })
export class LspRegistry {
  private readonly _servers = signal<LspServerInfo[]>([]);
  private readonly _availability = signal<Record<string, LspAvailability>>({});
  private loading?: Promise<void>;
  private readonly checking = new Map<string, Promise<void>>();

  /** Best first (priority, then id). */
  readonly servers = this._servers.asReadonly();
  /** By server id. A server that is not here has not been checked yet. */
  readonly availability = this._availability.asReadonly();

  /** Loads the static list once. Safe to call often. */
  load(): Promise<void> {
    this.loading ??= invoke<LspServerInfo[]>('lsp_registry')
      .then((list) => this._servers.set(list))
      .catch((error) => {
        this.loading = undefined; // allow a retry
        throw error;
      });
    return this.loading;
  }

  /** Servers for a Monaco language id, best first. Reactive when read inside a computed or effect. */
  forLanguage(languageId: string): LspServerInfo[] {
    return this._servers().filter((s) => s.languages.includes(languageId));
  }

  byId(id: string): LspServerInfo | undefined {
    return this._servers().find((s) => s.id === id);
  }

  /**
   * Checks the servers in `ids` that have not been checked yet (all of them when `force`).
   * Concurrent calls share the work. Detection reads the PATH this app started with.
   */
  async check(ids: readonly string[], force = false): Promise<void> {
    const need = ids.filter((id) => force || !(id in this._availability()));
    const fresh = need.filter((id) => !this.checking.has(id));
    if (fresh.length > 0) {
      const request = invoke<{ id: string; availability: LspAvailability }[]>('lsp_availability', {
        ids: fresh,
        usePath: true,
      })
        .then((list) =>
          this._availability.update((current) => ({
            ...current,
            ...Object.fromEntries(list.map((entry) => [entry.id, entry.availability])),
          })),
        )
        .finally(() => fresh.forEach((id) => this.checking.delete(id)));
      fresh.forEach((id) => this.checking.set(id, request));
    }
    await Promise.all(need.map((id) => this.checking.get(id)));
  }

  /** The candidates for one language, checked together so a pick never sees half the answer. */
  checkLanguage(languageId: string, force = false): Promise<void> {
    return this.check(
      this.forLanguage(languageId).map((s) => s.id),
      force,
    );
  }

  checkAll(force = false): Promise<void> {
    return this.check(
      this._servers().map((s) => s.id),
      force,
    );
  }
}
