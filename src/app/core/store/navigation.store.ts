import { computed, Injectable, signal } from '@angular/core';

export interface NavEntry {
  id: string;
  tabId: string;
  path: string;
  kind: 'open' | 'cursor';
  line: number | null;
  column: number | null;
  at: number;
  superseded: boolean;
}

/** What an update may change. An entry's id never changes. */
export type NavEntryPatch = Partial<Omit<NavEntry, 'id'>>;

/**
 * Navigation history state. Owns only its own state and exposes no way to remove entries:
 * `entries` is an append-only log, `trail` is the live path that back/forward walk.
 */
@Injectable({ providedIn: 'root' })
export class NavigationStore {
  private readonly _entries = signal<readonly NavEntry[]>([]);
  private readonly _trail = signal<readonly string[]>([]);
  private readonly _index = signal(-1);
  private readonly _navigating = signal(false);

  readonly entries = this._entries.asReadonly();
  readonly trail = this._trail.asReadonly();
  readonly index = this._index.asReadonly();
  readonly navigating = this._navigating.asReadonly();
  readonly canBack = computed(() => this._index() > 0);
  readonly canForward = computed(
    () => this._index() >= 0 && this._index() < this._trail().length - 1,
  );
  readonly current = computed(() => {
    const id = this._trail()[this._index()];
    return this._entries().find((entry) => entry.id === id) ?? null;
  });

  append(entry: NavEntry): void {
    this._entries.update((entries) => [...entries, entry]);
  }

  update(id: string, patch: NavEntryPatch): void {
    this._entries.update((entries) =>
      entries.map((entry) => (entry.id === id ? { ...entry, ...patch } : entry)),
    );
  }

  /** Stores a copy, so the caller's array can never alias the state. */
  setTrail(ids: readonly string[]): void {
    this._trail.set([...ids]);
  }

  setIndex(n: number): void {
    this._index.set(n);
  }

  setNavigating(b: boolean): void {
    this._navigating.set(b);
  }
}
